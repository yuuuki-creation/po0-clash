use futures::{FutureExt, StreamExt, TryFutureExt};
use h2_support::prelude::*;

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::io::DuplexStream;

struct Server {
    handle: tokio::runtime::Handle,
    reqs: Arc<AtomicUsize>,
    mk_data: Arc<dyn Fn() -> Bytes + Send + Sync>,
    _rt: tokio::runtime::Runtime,
}

impl Server {
    fn serve<F>(mk_data: F) -> Self
    where
        F: Fn() -> Bytes + Send + Sync + 'static,
    {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let handle = rt.handle().clone();
        Self {
            handle,
            reqs: Arc::new(AtomicUsize::new(0)),
            mk_data: Arc::new(mk_data),
            _rt: rt,
        }
    }

    // Concord: connect over an in-memory duplex stream instead of loopback TCP.
    // Upstream opens N=5000 loopback TCP connections per mode (10,000 per
    // test-h2 run), piling up TIME_WAIT sockets and exhausting macOS's 16,384
    // ephemeral ports (OS error 49 EADDRNOTAVAIL) under concurrent test runs.
    fn connect(&self) -> DuplexStream {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let reqs = self.reqs.clone();
        let mk_data = self.mk_data.clone();
        self.handle.spawn(async move {
            if let Err(e) = handle_request(server, reqs, mk_data).await {
                eprintln!("serve conn error: {:?}", e)
            }
        });
        client
    }

    fn request_count(&self) -> usize {
        self.reqs.load(Ordering::Acquire)
    }
}

async fn handle_request(
    socket: DuplexStream,
    reqs: Arc<AtomicUsize>,
    mk_data: Arc<dyn Fn() -> Bytes + Send + Sync>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut conn = server::handshake(socket).await?;
    while let Some(result) = conn.next().await {
        let (_, mut respond) = result?;
        reqs.fetch_add(1, Ordering::Release);
        let response = Response::builder().status(StatusCode::OK).body(()).unwrap();
        let mut send = respond.send_response(response, false)?;
        send.send_data(mk_data(), true)?;
    }
    Ok(())
}

#[test]
fn hammer_client_concurrency() {
    // This reproduces issue #326.
    const N: usize = 5000;

    let server = Server::serve(|| Bytes::from_static(b"hello world!"));

    let rsps = Arc::new(AtomicUsize::new(0));

    for i in 0..N {
        print!("sending {}", i);
        let rsps = rsps.clone();
        let io = server.connect();
        let client_fut = client::handshake(io).then(move |res| {
            let rsps = rsps;
            let (mut client, h2) = res.unwrap();
            let request = Request::builder()
                .uri("https://http2.akamai.com/")
                .body(())
                .unwrap();

            let (response, mut stream) = client.send_request(request, false).unwrap();
            stream.send_trailers(HeaderMap::new()).unwrap();

            tokio::spawn(async move {
                h2.await.unwrap();
            });

            response
                .and_then(|response| {
                    let mut body = response.into_body();

                    async move {
                        while let Some(res) = body.data().await {
                            res?;
                        }
                        body.trailers().await?;
                        Ok(())
                    }
                })
                .map_err(|e| {
                    panic!("client error: {:?}", e);
                })
                .map(move |_| {
                    rsps.fetch_add(1, Ordering::Release);
                })
        });

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(client_fut);
        println!("...done");
    }

    println!("all done");

    assert_eq!(N, rsps.load(Ordering::Acquire));
    assert_eq!(N, server.request_count());
}
