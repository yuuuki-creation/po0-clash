use std::io;

use concord_rpc::{Incoming, MessageChannel, MessageReader, MessageWriter, SendError};
use tokio::sync::mpsc;

/// A channel in memory standing for the transport.
pub struct MemoryChannel {
    incoming: mpsc::Receiver<Incoming>,
    outgoing: mpsc::Sender<Incoming>,
}

#[allow(
    dead_code,
    reason = "each test crate uses a different part of the channel"
)]
impl MemoryChannel {
    pub fn pair(depth: usize) -> (MemoryChannel, MemoryChannel) {
        let (a_tx, a_rx) = mpsc::channel(depth);
        let (b_tx, b_rx) = mpsc::channel(depth);
        (
            MemoryChannel {
                incoming: b_rx,
                outgoing: a_tx,
            },
            MemoryChannel {
                incoming: a_rx,
                outgoing: b_tx,
            },
        )
    }

    pub async fn send(&self, message: Vec<u8>) -> bool {
        self.outgoing.send(Incoming::Message(message)).await.is_ok()
    }

    /// Stands for a transport that skipped a message above its limit.
    pub async fn send_oversized(&self, len: u64) -> bool {
        self.outgoing
            .send(Incoming::Oversized { len })
            .await
            .is_ok()
    }

    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        match self.incoming.recv().await? {
            Incoming::Message(message) => Some(message),
            Incoming::Oversized { .. } => None,
        }
    }
}

pub struct MemoryReader(mpsc::Receiver<Incoming>);
pub struct MemoryWriter(mpsc::Sender<Incoming>);

impl MessageReader for MemoryReader {
    async fn recv(&mut self) -> io::Result<Option<Incoming>> {
        Ok(self.0.recv().await)
    }
}

impl MessageWriter for MemoryWriter {
    async fn send(&mut self, message: Vec<u8>) -> Result<(), SendError> {
        self.0
            .send(Incoming::Message(message))
            .await
            .map_err(|_| SendError::Broken(io::ErrorKind::BrokenPipe.into()))
    }
}

impl MessageChannel for MemoryChannel {
    type Reader = MemoryReader;
    type Writer = MemoryWriter;

    fn split(self) -> (MemoryReader, MemoryWriter) {
        (MemoryReader(self.incoming), MemoryWriter(self.outgoing))
    }
}
