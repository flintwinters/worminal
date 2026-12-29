pub mod commands;
pub mod delta;
pub mod tabs;
use super::*;

#[derive(Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: u32,
    pub tab: u32,
    pub length: usize,
}
impl Header {
    pub fn decode(bytes: &[u8; HEADER_BYTES], limit: usize) -> io::Result<Self> {
        let mut header = Payload::new(bytes);
        let version = header.u32()?;
        let kind = header.u32()?;
        let tab = header.u32()?;
        let length = header.u32()? as usize;
        if version != WIRE_VERSION || length > limit.min(MAX_PAYLOAD) {
            return Err(invalid("incompatible wire version or oversized packet"));
        }
        Ok(Self { kind, tab, length })
    }
}
mod storage {
    use super::*;
    pub trait Storage {
        fn reserve(&mut self, length: usize) -> io::Result<()>;
        fn extend(&mut self, bytes: &[u8]);
    }
}
pub(crate) use storage::Storage;
pub trait Output: Storage {
    fn word(&mut self, value: u32) -> io::Result<()> {
        self.reserve(4)?;
        self.extend(&value.to_be_bytes());
        Ok(())
    }
    fn string(&mut self, bytes: &[u8]) -> io::Result<()> {
        let length = u32::try_from(bytes.len()).map_err(|_| invalid("wire string too large"))?;
        self.reserve(
            bytes
                .len()
                .checked_add(4)
                .ok_or_else(|| invalid("wire string too large"))?,
        )?;
        self.extend(&length.to_be_bytes());
        self.extend(bytes);
        Ok(())
    }
    #[inline]
    fn packet(&mut self, kind: u32, tab: u32, parts: &[&[u8]]) -> io::Result<()> {
        let length = parts.iter().try_fold(0usize, |length, part| {
            length
                .checked_add(part.len())
                .ok_or_else(|| invalid("wire packet too large"))
        })?;
        if length > MAX_PAYLOAD {
            return Err(invalid("wire packet too large"));
        }
        // Reserve the complete frame before publishing any header bytes to a transport queue.
        self.reserve(HEADER_BYTES + length)?;
        let header = [WIRE_VERSION, kind, tab, length as u32].map(u32::to_be_bytes);
        self.extend(header.as_flattened());
        for part in parts {
            self.extend(part);
        }
        Ok(())
    }
}
pub struct Writer<'a> {
    storage: &'a mut [u8],
    used: usize,
}
impl<'a> Writer<'a> {
    pub fn new(storage: &'a mut [u8]) -> Self {
        Self { storage, used: 0 }
    }
    pub fn bytes(&self) -> &[u8] {
        &self.storage[..self.used]
    }
}
impl Output for Writer<'_> {}
impl Storage for Writer<'_> {
    fn reserve(&mut self, length: usize) -> io::Result<()> {
        if length > self.storage.len() - self.used {
            return Err(invalid("wire buffer limit exceeded"));
        }
        Ok(())
    }
    fn extend(&mut self, bytes: &[u8]) {
        let end = self.used + bytes.len();
        self.storage[self.used..end].copy_from_slice(bytes);
        self.used = end;
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameState {
    pub columns: u32,
    pub rows: u32,
    pub cursor_x: u32,
    pub cursor_y: u32,
    pub scroll: u32,
    pub alternate: bool,
}
impl FrameState {
    pub fn validate(&self) -> io::Result<()> {
        if self.columns == 0
            || self.columns > WORKSPACE_MAX_COLS
            || self.rows == 0
            || self.rows > WORKSPACE_MAX_ROWS
            || self.cursor_x >= self.columns
            || self.cursor_y >= self.rows
            || self.scroll > i32::MAX as u32
        {
            return Err(invalid("Invalid Worp viewport geometry."));
        }
        Ok(())
    }
}

/// Borrowed producer operations avoid constructing an owned Event for every painted row.
pub enum FrameRef<'a> {
    Start(FrameState),
    Row {
        row: u32,
        column: Option<u32>,
        cells: &'a [u8],
    },
    CopyRows {
        source: u32,
        destination: u32,
        count: u32,
    },
    Links {
        row: u32,
        runs: &'a [u8],
    },
    Finish,
}
pub(crate) fn validate_copy(source: u32, destination: u32, count: u32) -> io::Result<()> {
    if count == 0
        || count > WORKSPACE_MAX_ROWS
        || source > WORKSPACE_MAX_ROWS - count
        || destination > WORKSPACE_MAX_ROWS - count
    {
        return Err(invalid("Invalid Worp event."));
    }
    Ok(())
}

#[inline]
pub fn append_frame(output: &mut impl Output, tab: u32, frame: FrameRef<'_>) -> io::Result<()> {
    match frame {
        FrameRef::Start(frame) => {
            frame.validate()?;
            let values = [
                frame.columns,
                frame.rows,
                frame.cursor_x,
                frame.cursor_y,
                frame.scroll,
                u32::from(frame.alternate),
            ]
            .map(u32::to_be_bytes);
            output.packet(WIRE_FRAME, tab, &[values.as_flattened()])
        }
        FrameRef::Row { row, column, cells } => {
            if row >= WORKSPACE_MAX_ROWS
                || cells.is_empty()
                || cells.len() % WIRE_CELL_BYTES as usize != 0
                || cells.len() / WIRE_CELL_BYTES as usize > WORKSPACE_MAX_COLS as usize
                || column.is_some_and(|column| column >= WORKSPACE_MAX_COLS)
            {
                return Err(invalid("Invalid Worp event."));
            }
            if column.unwrap_or(0) as usize + cells.len() / WIRE_CELL_BYTES as usize
                > WORKSPACE_MAX_COLS as usize
            {
                return Err(invalid("Invalid Worp event."));
            }
            let row = row.to_be_bytes();
            if let Some(column) = column {
                output.packet(WIRE_ROW_SPAN, tab, &[&row, &column.to_be_bytes(), cells])
            } else {
                output.packet(WIRE_ROW, tab, &[&row, cells])
            }
        }
        FrameRef::CopyRows {
            source,
            destination,
            count,
        } => {
            validate_copy(source, destination, count)?;
            let values = [source, destination, count].map(u32::to_be_bytes);
            output.packet(WIRE_COPY_ROWS, tab, &[values.as_flattened()])
        }
        FrameRef::Links { row, runs } => {
            if row >= WORKSPACE_MAX_ROWS {
                return Err(invalid("Invalid Worp event."));
            }
            output.packet(WIRE_ROW_LINKS, tab, &[&row.to_be_bytes(), runs])
        }
        FrameRef::Finish => output.packet(WIRE_FRAME_FINISH, tab, &[]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_budget_is_atomic() {
        let mut storage = [0; HEADER_BYTES + 4];
        let mut output = Writer::new(&mut storage);
        output.packet(WIRE_INPUT, 7, &[b"ab", b"cd"]).unwrap();
        assert!(append_frame(&mut output, 7, FrameRef::Finish).is_err());
        let (header, body) = output.bytes().split_at(HEADER_BYTES);
        let header = header.try_into().unwrap();
        assert_eq!(
            Header::decode(header, 4).unwrap(),
            Header {
                kind: WIRE_INPUT,
                tab: 7,
                length: 4
            }
        );
        assert!(Header::decode(header, 3).is_err());
        assert_eq!(body, b"abcd");
    }
}
