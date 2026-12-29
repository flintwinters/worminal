use super::*;
/// A bounded encoder. Failed writes leave the existing encoded message unchanged.
#[derive(Debug)]
pub struct Buffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::with_limit(MAX_PAYLOAD)
    }
}

impl Buffer {
    pub fn with_limit(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }

    /// Reserve additional storage without changing encoded bytes or bypassing the bound.
    #[inline]
    pub fn reserve(&mut self, extra: usize) -> io::Result<()> {
        if extra > self.limit.saturating_sub(self.bytes.len()) {
            return Err(invalid("wire buffer limit exceeded"));
        }
        self.bytes.reserve(extra);
        Ok(())
    }

    pub fn put_u32(&mut self, value: u32) -> io::Result<()> {
        self.put_bytes(&value.to_be_bytes())
    }

    // Cell encoding crosses the crate boundary for every fixed-size cell. Inlining lets the caller
    // specialize the copy instead of invoking the generic slice append thousands of times per frame.
    #[inline]
    pub fn put_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.reserve(bytes.len())?;
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    pub fn put_string(&mut self, bytes: &[u8]) -> io::Result<()> {
        let length = u32::try_from(bytes.len()).map_err(|_| invalid("wire string too large"))?;
        self.reserve(4 + bytes.len())?;
        self.bytes.extend_from_slice(&length.to_be_bytes());
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    pub fn append_packet(&mut self, packet: &Packet) -> io::Result<()> {
        self.append_packet_bytes(packet.kind, packet.tab, &packet.body)
    }

    pub fn append_packet_bytes(&mut self, kind: u32, tab: u32, body: &[u8]) -> io::Result<()> {
        self.append_packet_parts(kind, tab, &[body])
    }

    /// Encode borrowed body fragments with one preflight and no intermediate body allocation.
    pub fn append_packet_parts(&mut self, kind: u32, tab: u32, parts: &[&[u8]]) -> io::Result<()> {
        master::Output::packet(self, kind, tab, parts)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Packet {
    pub kind: u32,
    pub tab: u32,
    pub body: Vec<u8>,
}

impl Packet {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut output = Buffer::with_limit(MAX_PAYLOAD + HEADER_BYTES);
        output.append_packet(self)?;
        Ok(output.into_bytes())
    }
}

enum State {
    Header {
        bytes: [u8; HEADER_BYTES],
        used: usize,
    },
    Body {
        kind: u32,
        tab: u32,
        length: usize,
        bytes: Vec<u8>,
    },
    Failed,
}

/// Incremental framing with one pending packet and a bounded allocation after header validation.
pub struct Decoder {
    state: State,
}

impl Default for Decoder {
    fn default() -> Self {
        Self {
            state: State::Header {
                bytes: [0; HEADER_BYTES],
                used: 0,
            },
        }
    }
}

impl Decoder {
    /// Returns consumed bytes and at most one complete packet. Feed any remainder separately.
    pub fn push(&mut self, mut input: &[u8]) -> io::Result<(usize, Option<Packet>)> {
        let original = input.len();
        loop {
            match &mut self.state {
                State::Header { bytes, used } => {
                    let count = (HEADER_BYTES - *used).min(input.len());
                    bytes[*used..*used + count].copy_from_slice(&input[..count]);
                    *used += count;
                    input = &input[count..];
                    if *used != HEADER_BYTES {
                        return Ok((original - input.len(), None));
                    }
                    let header = master::Header::decode(bytes, MAX_PAYLOAD)
                        .inspect_err(|_| self.state = State::Failed)?;
                    let master::Header { kind, tab, length } = header;
                    self.state = State::Body {
                        kind,
                        tab,
                        length,
                        bytes: Vec::with_capacity(length),
                    };
                }
                State::Body { length, bytes, .. } => {
                    let count = (*length - bytes.len()).min(input.len());
                    bytes.extend_from_slice(&input[..count]);
                    input = &input[count..];
                    if bytes.len() != *length {
                        return Ok((original - input.len(), None));
                    }
                    let state = mem::replace(&mut self.state, Self::default().state);
                    let State::Body {
                        kind, tab, bytes, ..
                    } = state
                    else {
                        unreachable!()
                    };
                    return Ok((
                        original - input.len(),
                        Some(Packet {
                            kind,
                            tab,
                            body: bytes,
                        }),
                    ));
                }
                State::Failed => {
                    return Err(invalid("wire decoder is closed after a framing error"))
                }
            }
        }
    }
}

impl master::Output for Buffer {}
impl master::Storage for Buffer {
    fn reserve(&mut self, length: usize) -> io::Result<()> {
        self.reserve(length)
    }
    fn extend(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes)
    }
}
