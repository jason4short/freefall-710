//! HTTP requests to the firmware's server from a testbench host, made with
//! the `reqwless` client over a TCP connection on the host's IP stack. Each
//! request runs the simulation until its response is complete.

use core::net::SocketAddrV4;
use std::sync::{Arc, Mutex};

use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_time::Duration;
use freefall_sim_kernel::Sim;
use reqwless::client::HttpConnection;
pub use reqwless::request::Method;
use reqwless::request::{Request, RequestBody, RequestBuilder};

use crate::net::{Host, TcpState};

/// Size of each direction's buffer in the TCP connection.
const TCP_BUFFER_SIZE: usize = 4096;

/// Largest response, headers and body together, a request can take.
const RESPONSE_BUFFER_SIZE: usize = 1024 * 1024;

/// An HTTP client: requests from `host` to the server at `server`.
#[derive(Clone, Copy)]
pub struct HttpClient {
    pub host: Host,
    pub server: SocketAddrV4,
    /// How long a whole exchange may take before the request fails.
    pub timeout: Duration,
}

impl HttpClient {
    pub fn new(host: Host, server: SocketAddrV4) -> Self {
        Self { host, server, timeout: Duration::from_secs(30) }
    }

    /// `GET`s `path`. Panics if no complete response comes back.
    pub fn get(&self, sim: &mut Sim, path: &str) -> Response {
        self.request(sim, Method::GET, path, &[], None)
            .unwrap_or_else(|error| panic!("GET {path}: {error}"))
    }

    /// `POST`s `body` to `path` as JSON. Panics if no complete response comes
    /// back.
    pub fn post_json(&self, sim: &mut Sim, path: &str, body: &serde_json::Value) -> Response {
        let body = body.to_string();
        let headers = [("Content-Type", "application/json")];
        self.request(sim, Method::POST, path, &headers, Some(body.as_bytes()))
            .unwrap_or_else(|error| panic!("POST {path}: {error}"))
    }

    /// Makes one request on a fresh connection, and runs the simulation until
    /// the response is complete and the connection closed. `body`, if any,
    /// goes with a `Content-Length`. `Err` says why there is no response:
    /// the connection failed, it took longer than
    /// [`timeout`](Self::timeout), or what came back is not a valid
    /// response.
    pub fn request(
        &self,
        sim: &mut Sim,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<Response, String> {
        let exchange = Exchange {
            server: self.server,
            method,
            path: path.into(),
            headers: headers
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            body: body.map(<[u8]>::to_vec),
        };
        let result = Arc::new(Mutex::new(None));
        sim.register_task(exchange.run(self.host.stack(), result.clone()));
        sim.run_until(self.timeout, || result.lock().unwrap().is_some());
        let result = result.lock().unwrap().take();
        result.unwrap_or_else(|| {
            Err(format!(
                "no complete response within {} s",
                self.timeout.as_secs()
            ))
        })
    }

    /// Sends `bytes` on a fresh connection, and runs the simulation until the
    /// server closes it. Returns everything that came back. For requests no
    /// well-behaved client would make.
    pub fn exchange(&self, sim: &mut Sim, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let connection = self.host.connect(sim, self.server);
        connection.lock().unwrap().send(bytes);
        sim.run_until(self.timeout, || connection.lock().unwrap().is_finished());
        let mut connection = connection.lock().unwrap();
        match connection.state() {
            TcpState::Closed => Ok(connection.take_received()),
            TcpState::Failed(error) => Err(error.clone()),
            _ => Err(format!(
                "no complete response within {} s ({} bytes received)",
                self.timeout.as_secs(),
                connection.received().len()
            )),
        }
    }
}

/// One request, owned, for the task that makes it.
struct Exchange {
    server: SocketAddrV4,
    method: Method,
    path: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

impl Exchange {
    /// Makes the request, and leaves the outcome in `result`.
    async fn run(
        self,
        stack: Stack<'static>,
        result: Arc<Mutex<Option<Result<Response, String>>>>,
    ) {
        let outcome = self.make(stack).await;
        *result.lock().unwrap() = Some(outcome);
    }

    async fn make(&self, stack: Stack<'static>) -> Result<Response, String> {
        let mut rx_buffer = vec![0; TCP_BUFFER_SIZE];
        let mut tx_buffer = vec![0; TCP_BUFFER_SIZE];
        let mut socket = TcpSocket::new(stack, &mut rx_buffer, &mut tx_buffer);
        socket
            .connect(self.server)
            .await
            .map_err(|error| format!("connect failed: {error:?}"))?;

        let host = self.server.ip().to_string();
        let headers: Vec<(&str, &str)> = [("Connection", "close")]
            .into_iter()
            .chain(self.headers.iter().map(|(n, v)| (n.as_str(), v.as_str())))
            .collect();
        let request = Request::new(self.method, &self.path)
            .host(&host)
            .headers(&headers);
        let response = match &self.body {
            None => send(&mut socket, request.build()).await,
            Some(body) => send(&mut socket, request.body(body.as_slice()).build()).await,
        };

        // Close our side and wait for that to reach the server, as a real
        // client would. Just dropping the socket would leave the server's end
        // half open, holding one of its few connection slots until it times
        // out.
        socket.close();
        let _ = socket.flush().await;
        response
    }
}

/// Sends `request` on `socket` and reads the whole response.
async fn send<B: RequestBody>(
    socket: &mut TcpSocket<'_>,
    request: Request<'_, B>,
) -> Result<Response, String> {
    let mut connection = HttpConnection::Plain(socket);
    let mut buffer = vec![0; RESPONSE_BUFFER_SIZE];
    let response = connection
        .send(request, &mut buffer)
        .await
        .map_err(|error| format!("request failed: {error:?}"))?;
    let status = response.status.0;
    let headers = response
        .headers()
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, value)| {
            (
                name.to_ascii_lowercase(),
                String::from_utf8_lossy(value).into_owned(),
            )
        })
        .collect();
    let body = response
        .body()
        .read_to_end()
        .await
        .map_err(|error| format!("reading the body failed: {error:?}"))?
        .to_vec();
    Ok(Response { status, headers, body })
}

/// An HTTP response.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    /// Header names are lower-cased.
    pub headers: Vec<(String, String)>,
    /// The body, with any chunked transfer encoding undone.
    pub body: Vec<u8>,
}

impl Response {
    /// The value of header `name`, in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The body as text, with any invalid UTF-8 replaced.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body as JSON. Panics if it is not JSON.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("response body is not JSON ({e}): {}", self.text()))
    }
}
