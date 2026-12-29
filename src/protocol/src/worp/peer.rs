//! Node negotiation before workspace access, on the same ordered stream as the eventual bridge.
use super::stream::read_packet;
use crate::{invalid, Packet, WIRE_PEER};
use std::io::{self, Read, Write};

#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    Version(String),
    Upgrade,
    Finish,
    Config,
    Bridge,
    BridgeExisting,
}

impl Message {
    pub fn send(&self, mut writer: impl Write) -> io::Result<()> {
        let body = match self {
            Self::Version(version) => format!("version {version}").into_bytes(),
            Self::Upgrade => b"upgrade".to_vec(),
            Self::Finish => b"finish".to_vec(),
            Self::Config => b"config".to_vec(),
            Self::Bridge => b"bridge".to_vec(),
            Self::BridgeExisting => b"bridge-existing".to_vec(),
        };
        writer.write_all(
            &Packet {
                kind: WIRE_PEER,
                tab: 0,
                body,
            }
            .encode()?,
        )?;
        writer.flush()
    }

    pub fn receive(mut reader: impl Read) -> io::Result<Self> {
        let packet = read_packet(&mut reader)?;
        if packet.kind != WIRE_PEER || packet.tab != 0 {
            return Err(invalid("Expected Worp peer negotiation."));
        }
        match packet.body.as_slice() {
            b"upgrade" => Ok(Self::Upgrade),
            b"finish" => Ok(Self::Finish),
            b"config" => Ok(Self::Config),
            b"bridge" => Ok(Self::Bridge),
            b"bridge-existing" => Ok(Self::BridgeExisting),
            body => {
                let version = body
                    .strip_prefix(b"version ")
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                    .filter(|text| !text.is_empty() && text.len() <= 64)
                    .ok_or_else(|| invalid("Unknown Worp peer message."))?;
                Ok(Self::Version(version.to_owned()))
            }
        }
    }
}
