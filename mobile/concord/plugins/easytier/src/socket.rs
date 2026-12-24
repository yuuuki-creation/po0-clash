//! easytier-core's socket traits over handles Concord holds. An operation registers its waiter
//! before it asks Concord, so a notification that lands before [`abi::AGAIN`] is seen is kept.

use std::future::poll_fn;
use std::io;
use std::net::SocketAddr;
use std::pin::{Pin, pin};
use std::task::{Context, Poll};

use async_trait::async_trait;
use concord_easytier_abi as abi;
use easytier_core::socket::tcp::{VirtualTcpListener, VirtualTcpSocket};
use easytier_core::socket::udp::VirtualUdpSocket;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::core::Handle;

fn failure(code: i64) -> io::Error {
    if code == abi::CLOSED {
        io::ErrorKind::ConnectionAborted.into()
    } else {
        io::Error::other("Concord's socket failed")
    }
}

pub(crate) struct Tcp {
    handle: Handle,
    local: SocketAddr,
    peer: SocketAddr,
}

impl Tcp {
    pub(crate) async fn connect(handle: Handle) -> io::Result<Tcp> {
        let (local, peer) = poll_fn(|cx| {
            handle.slot.write.register(cx);
            match handle.connected() {
                Ok(addrs) => Poll::Ready(Ok(addrs)),
                Err(abi::AGAIN) => Poll::Pending,
                Err(code) => Poll::Ready(Err(failure(code))),
            }
        })
        .await?;
        Ok(Tcp {
            handle,
            local,
            peer,
        })
    }
}

impl AsyncRead for Tcp {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        self.handle.slot.read.register(cx);
        let dst = buf.initialize_unfilled();
        let mut from = abi::Addr::default();
        match self.handle.read(dst.as_mut_ptr(), dst.len(), &mut from) {
            abi::AGAIN => Poll::Pending,
            abi::EOF => Poll::Ready(Ok(())),
            n => match usize::try_from(n) {
                Ok(0) => Poll::Ready(Err(failure(abi::FAILED))),
                Ok(len) => {
                    buf.advance(len);
                    Poll::Ready(Ok(()))
                }
                Err(_) => Poll::Ready(Err(failure(n))),
            },
        }
    }
}

impl AsyncWrite for Tcp {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        self.handle.slot.write.register(cx);
        match self.handle.write(data, &abi::Addr::default()) {
            abi::AGAIN => Poll::Pending,
            n => Poll::Ready(usize::try_from(n).map_err(|_| failure(n))),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.handle.slot.write.register(cx);
        match self.handle.flush() {
            abi::OK => Poll::Ready(Ok(())),
            abi::AGAIN => Poll::Pending,
            code => Poll::Ready(Err(failure(code))),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.handle.slot.write.register(cx);
        match self.handle.shutdown() {
            abi::OK => Poll::Ready(Ok(())),
            abi::AGAIN => Poll::Pending,
            code => Poll::Ready(Err(failure(code))),
        }
    }
}

impl VirtualTcpSocket for Tcp {
    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }

    fn peer_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.peer)
    }
}

pub(crate) struct Listener {
    pub(crate) handle: Handle,
    pub(crate) local: SocketAddr,
}

#[async_trait]
impl VirtualTcpListener for Listener {
    type Socket = Tcp;

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }

    async fn accept(&self) -> io::Result<(Tcp, SocketAddr)> {
        loop {
            let mut ready = pin!(self.handle.slot.read.sharers.notified());
            ready.as_mut().enable();
            match self.handle.accept() {
                Ok((handle, local, peer)) => {
                    let tcp = Tcp {
                        handle,
                        local,
                        peer,
                    };
                    return Ok((tcp, peer));
                }
                Err(abi::AGAIN) => ready.await,
                Err(code) => return Err(failure(code)),
            }
        }
    }
}

pub(crate) struct Udp {
    pub(crate) handle: Handle,
    pub(crate) local: SocketAddr,
}

#[async_trait]
impl VirtualUdpSocket for Udp {
    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }

    async fn send_to(&self, data: &[u8], addr: SocketAddr) -> io::Result<usize> {
        let to = abi::Addr::new(addr);
        loop {
            let mut ready = pin!(self.handle.slot.write.sharers.notified());
            ready.as_mut().enable();
            match self.handle.write(data, &to) {
                abi::AGAIN => ready.await,
                n => return usize::try_from(n).map_err(|_| failure(n)),
            }
        }
    }

    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        loop {
            let mut ready = pin!(self.handle.slot.read.sharers.notified());
            ready.as_mut().enable();
            let mut from = abi::Addr::default();
            match self.handle.read(buf.as_mut_ptr(), buf.len(), &mut from) {
                abi::AGAIN => ready.await,
                n => {
                    let len = usize::try_from(n).map_err(|_| failure(n))?;
                    let from = from.get().ok_or_else(|| failure(abi::FAILED))?;
                    return Ok((len, from));
                }
            }
        }
    }
}
