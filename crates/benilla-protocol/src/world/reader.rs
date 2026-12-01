use std::io::Read;
use std::net::TcpStream;

use anyhow::{anyhow, Result};

use crate::messages::{self, ServerPacket};

use super::cipher::{read_server_header, Decrypter};
use super::recv_packet;

/// The read half of a split [`WorldSession`](super::WorldSession): cloned socket and decrypter,
/// and what the connection learned before the split, for
/// [`WorldSession::rejoin`](super::WorldSession::rejoin).
pub struct WorldReader {
    pub(super) stream: TcpStream,
    pub(super) decrypter: Decrypter,
    pub(super) link: super::session::LinkFacts,
    pub(super) warden: crate::warden::SharedWarden,
}

impl WorldReader {
    /// Read + decrypt one server packet (blocking).
    pub fn recv(&mut self) -> Result<ServerPacket> {
        recv_packet(&mut self.stream, Some(&mut self.decrypter))
    }

    /// Warden data off the world stream: its scripts, then [`crate::SessionEvent::WardenReplies`]
    /// for the writer to send what it queued, as the reference runs a check's script before the
    /// reply leaves. A module or seed benilla cannot answer ends the stream.
    fn warden(&mut self, body: &[u8]) -> Result<Vec<crate::SessionEvent>> {
        let received = self
            .warden
            .lock()
            .map_err(|_| anyhow!("Warden lock"))?
            .receive(body)?;
        let mut events: Vec<crate::SessionEvent> = received
            .scripts
            .into_iter()
            .map(|chunk| crate::SessionEvent::WardenScript { chunk })
            .collect();
        events.push(crate::SessionEvent::WardenReplies);
        Ok(events)
    }

    /// Read one packet and decode it into a [`crate::Poll`]; errors only when the socket fails. The
    /// whole body is read before parsing, so an unparseable packet is skipped, the stream aligned.
    pub fn poll(&mut self) -> Result<crate::Poll> {
        let (body_len, opcode) = read_server_header(&mut self.stream, Some(&mut self.decrypter))
            .map_err(|e| anyhow!("world stream closed: {e}"))?;
        let mut body = vec![0u8; body_len];
        if let Err(e) = self.stream.read_exact(&mut body) {
            return Err(anyhow!("world stream closed: {e}"));
        }
        super::received(opcode, body_len);
        if opcode == crate::messages::opcode::SMSG_WARDEN_DATA {
            return Ok(crate::Poll::Events {
                opcode,
                events: self.warden(&body)?,
                tail: 0,
            });
        }
        match messages::parse_server_with_tail(opcode, &body) {
            Ok((packet, tail)) => {
                let mut events = crate::decode(packet);
                // The answer as received, ahead of what it decoded to, for the client's caches.
                if crate::PERSISTED_RESPONSES.contains(&opcode) {
                    events.insert(0, crate::SessionEvent::QueryAnswer { opcode, body });
                }
                Ok(crate::Poll::Events {
                    opcode,
                    events,
                    tail,
                })
            }
            Err(e) => Ok(crate::Poll::Skipped {
                opcode,
                reason: format!(
                    "opcode {opcode:#06x} ({}): {e} [{body_len}B: {}]",
                    messages::opcode_name(opcode).unwrap_or("?"),
                    hex_preview(&body, 64)
                ),
            }),
        }
    }
}

/// Hex of the first `max` bytes of `body`, `…` when truncated, for decoding a packet by hand.
fn hex_preview(body: &[u8], max: usize) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    for b in body.iter().take(max) {
        let _ = write!(s, "{b:02x} ");
    }
    if body.len() > max {
        s.push('…');
    }
    s.trim_end().to_string()
}
