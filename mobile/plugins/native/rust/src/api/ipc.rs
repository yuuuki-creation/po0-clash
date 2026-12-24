use crate::frb_generated::StreamSink;
use crate::ipc;
use flutter_rust_bridge::for_generated::SseCodec;
use flutter_rust_bridge::frb;

pub enum IpcEventKind {
    Connected,
    Message,
    Disconnected,
    Failed,
}

pub struct IpcEvent {
    pub kind: IpcEventKind,
    pub pid: Option<u32>,
    pub connection: Option<u64>,
    pub payload: Vec<u8>,
    pub error: Option<String>,
}

fn bridge(event: ipc::Event) -> IpcEvent {
    let (kind, pid, connection, payload, error) = match event {
        ipc::Event::Connected { pid, connection } => (
            IpcEventKind::Connected,
            pid,
            Some(connection),
            Vec::new(),
            None,
        ),
        ipc::Event::Message(payload) => (IpcEventKind::Message, None, None, payload, None),
        ipc::Event::Disconnected { error } => {
            (IpcEventKind::Disconnected, None, None, Vec::new(), error)
        }
        ipc::Event::Failed(error) => (IpcEventKind::Failed, None, None, Vec::new(), Some(error)),
    };
    IpcEvent {
        kind,
        pid,
        connection,
        payload,
        error,
    }
}

#[frb(opaque)]
pub struct IpcServer {
    server: ipc::Server,
}

impl IpcServer {
    pub fn bind(address: String) -> Result<IpcServer, String> {
        let server = ipc::Server::bind(address).map_err(|error| error.to_string())?;
        Ok(Self { server })
    }

    pub fn events(&self, sink: StreamSink<IpcEvent, SseCodec>) {
        self.server
            .events(Box::new(move |event| sink.add(bridge(event)).is_ok()));
    }

    #[frb(sync)]
    pub fn send(&self, message: Vec<u8>) -> Result<(), String> {
        self.server
            .send(&message, None)
            .map_err(|error| error.to_string())
    }

    /// False, unsent, when `connection` is no longer the one connected.
    #[frb(sync)]
    pub fn send_to(&self, message: Vec<u8>, connection: u64) -> Result<bool, String> {
        match self.server.send(&message, Some(connection)) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotConnected => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn close(&self) {
        self.server.close();
    }
}
