//! The world server (`mangosd`) connection, opened with the realm logon's SRP6 session key.
//!
//! `SMSG_AUTH_CHALLENGE` (server seed) and `CMSG_AUTH_SESSION` (build, uppercased account, client
//! seed, SHA1 over key and seeds) travel plain; every header after them is encrypted (4-byte
//! server, 6-byte client), bodies never, starting with `SMSG_AUTH_RESPONSE`. 3.3.5a keeps that
//! shape with its own cipher and layouts ([`cipher`]).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::OnceLock;

use anyhow::{anyhow, Result};

use crate::messages::{self, ServerPacket};

use cipher::{Decrypter, Encrypter};

mod cipher;
mod movement;
mod reader;
mod session;
mod writer;

pub use movement::client_uptime_ms;
pub use reader::WorldReader;
pub use session::{WorldAuthReject, WorldConnectEvent, WorldSession};

pub use writer::WorldWriter;

/// The stock `mangosd` port, for probes that dial the world server without a realm list.
pub const WORLD_PORT: u16 = 8085;

/// Read and decrypt one packet, unparsed: its opcode and body. `decrypter` is `None` only for
/// `SMSG_AUTH_CHALLENGE`.
pub(super) fn recv_raw(
    stream: &mut TcpStream,
    decrypter: Option<&mut Decrypter>,
) -> Result<(u16, Vec<u8>)> {
    let (body_len, opcode) = cipher::read_server_header(stream, decrypter)
        .map_err(|e| anyhow!("reading world header: {e}"))?;
    let mut body = vec![0u8; body_len];
    stream
        .read_exact(&mut body)
        .map_err(|e| anyhow!("reading world body (opcode {opcode:#x}, {body_len} bytes): {e}"))?;
    received(opcode, body_len);
    Ok((opcode, body))
}

/// Read, decrypt and parse one packet; `decrypter` is `None` only for `SMSG_AUTH_CHALLENGE`. A
/// body that does not parse is an [`Unparsed`] error.
pub(super) fn recv_packet(
    stream: &mut TcpStream,
    decrypter: Option<&mut Decrypter>,
) -> Result<ServerPacket> {
    let (opcode, body) = recv_raw(stream, decrypter)?;
    messages::parse_server(opcode, &body).map_err(|e| {
        Unparsed {
            opcode,
            reason: e.to_string(),
        }
        .into()
    })
}

/// A packet whose body did not parse. The whole body was read, so the stream is still aligned and
/// a reader may skip it and go on, as [`WorldReader::poll`] does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unparsed {
    pub opcode: u16,
    pub reason: String,
}

impl std::fmt::Display for Unparsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parsing opcode {:#x}: {}", self.opcode, self.reason)
    }
}

impl std::error::Error for Unparsed {}

/// What [`observe_sends`] takes: called with a sent packet's opcode and body length.
pub type SendObserver = fn(opcode: u16, body_len: usize);

static SEND_OBSERVER: OnceLock<SendObserver> = OnceLock::new();

/// Report every client packet that reaches a world socket, from the `CMSG_AUTH_SESSION` of the
/// handshake through each [`WorldSession`] and [`WorldWriter`] send, on the thread that wrote it
/// and right after the write. The first observer set is kept for the process; with none set a send
/// pays one atomic load.
pub fn observe_sends(observer: SendObserver) {
    let _ = SEND_OBSERVER.set(observer);
}

/// What [`observe_receives`] takes: called with a received packet's opcode and body length.
pub type ReceiveObserver = fn(opcode: u16, body_len: usize);

static RECEIVE_OBSERVER: OnceLock<ReceiveObserver> = OnceLock::new();

/// Report every server packet read off a world socket, from `SMSG_AUTH_CHALLENGE` through each
/// [`WorldReader::poll`], on the reading thread right after its body is read. The first observer
/// set is kept for the process.
pub fn observe_receives(observer: ReceiveObserver) {
    let _ = RECEIVE_OBSERVER.set(observer);
}

/// One packet read whole, for the [`observe_receives`] observer.
pub(super) fn received(opcode: u16, body_len: usize) {
    if let Some(observer) = RECEIVE_OBSERVER.get() {
        observer(opcode, body_len);
    }
}

/// Write one client packet: a 6-byte header, its size counting opcode and body, then the body.
/// The sole write path of the world socket, so the one place [`observe_sends`] reports from.
pub(super) fn send_packet(
    stream: &mut TcpStream,
    encrypter: Option<&mut Encrypter>,
    opcode: u16,
    body: &[u8],
) -> Result<()> {
    let size = (body.len() + 4) as u16;
    let mut header = {
        let s = size.to_be_bytes();
        // The client header's opcode field is 4 bytes wide; widen the 16-bit opcode to fill it.
        let o = u32::from(opcode).to_le_bytes();
        [s[0], s[1], o[0], o[1], o[2], o[3]]
    };
    if let Some(e) = encrypter {
        e.encrypt(&mut header);
    }
    // One write, not two: header and body leave as one segment.
    let mut packet = Vec::with_capacity(header.len() + body.len());
    packet.extend_from_slice(&header);
    packet.extend_from_slice(body);
    stream
        .write_all(&packet)
        .map_err(|e| anyhow!("sending opcode {opcode:#x}: {e}"))?;
    if let Some(observer) = SEND_OBSERVER.get() {
        observer(opcode, body.len());
    }
    Ok(())
}
