//! The session proof of `CMSG_AUTH_SESSION`: the client's random seed and the digest binding the
//! account and session key to it and the server's seed, as 0x464830 builds it.

use rand::{thread_rng, RngCore};
use sha1::{Digest, Sha1};

use crate::{NormalizedString, SESSION_KEY_LENGTH};

/// `world_server_proof = SHA1( user | 0u32 | client_seed | server_seed | K )`.
fn world_server_proof(
    username: &NormalizedString,
    session_key: &[u8; SESSION_KEY_LENGTH],
    server_seed: u32,
    client_seed: u32,
) -> [u8; 20] {
    let mut h = Sha1::new();
    h.update(username.as_ref().as_bytes());
    h.update(0u32.to_le_bytes());
    h.update(client_seed.to_le_bytes());
    h.update(server_seed.to_le_bytes());
    h.update(session_key);
    h.finalize().into()
}

/// The client's random seed for the world handshake.
#[derive(Debug, Clone, Copy)]
pub struct ProofSeed {
    seed: u32,
}

impl ProofSeed {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            seed: thread_rng().next_u32(),
        }
    }

    /// The client seed to send in `CMSG_AUTH_SESSION`.
    pub const fn seed(&self) -> u32 {
        self.seed
    }

    /// The client proof, binding the session key to both seeds.
    pub fn into_client_proof(
        self,
        username: &NormalizedString,
        session_key: [u8; SESSION_KEY_LENGTH],
        server_seed: u32,
    ) -> [u8; 20] {
        world_server_proof(username, &session_key, server_seed, self.seed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected digest is Python `hashlib.sha1` over the bytes of the formula.
    #[test]
    fn the_client_proof_hashes_account_both_seeds_and_session_key() {
        let seed = ProofSeed { seed: 0x0102_0304 };
        let session_key = std::array::from_fn(|i| (i as u8).wrapping_mul(7).wrapping_add(3));
        let username = NormalizedString::new("alice").unwrap();
        assert_eq!(
            seed.into_client_proof(&username, session_key, 0xDEAD_BEEF),
            [
                0x67, 0x2d, 0x8c, 0x42, 0x38, 0xd3, 0xaa, 0xcb, 0xdb, 0x46, 0x2e, 0xfd, 0x66, 0xee,
                0xc8, 0xab, 0x1c, 0xfc, 0x28, 0x5a
            ]
        );
    }
}
