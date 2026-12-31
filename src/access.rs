//! Owner-controlled WebUI gateway. Only the dedicated Unix socket speaks HTTP.
#[cfg(test)]
mod tests;

use crate::os_proc;
use crate::protocol::{
    ListGroupsResp, MessageView, ReadSnapshotReq, ReadSnapshotResp, StopTurnResp, SubmitTurnReq,
    SubmitTurnResp, TurnSummaryView,
};
use crate::runtime;
use crate::storage::{self, ApiError, ApiResult};
use crate::{MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const SOCKET: &str = "webui.sock";
const MAX_HEAD: usize = 8192;
const MAX_CONNECTIONS: usize = 8;
const MESSAGE_PAGE: usize = 30;
const IO_BUDGET: Duration = Duration::from_secs(3);
const LOGIN_TTL: Duration = Duration::from_secs(120);
const SESSION_TTL: Duration = Duration::from_secs(3600);
const WINDOW: Duration = Duration::from_secs(60);
const COOKIE: &str = "__Host-swarmbot";
const PREFIX: &str = "/api/swarm";
type SecretHash = [u8; 32];
static SERVERS: LazyLock<Mutex<HashMap<PathBuf, Server>>> = LazyLock::new(Mutex::default);

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Control {
    Status {},
    Open {},
    Close {},
    Im {},
}

/// Private desktop UDS only. Never reachable via the HTTP route table.
pub fn handle(dir: &Path, body: Value) -> ApiResult<Value> {
    let action = serde_json::from_value(body)
        .map_err(|_| ApiError::new("INVALID_REQUEST", "远程入口操作不支持这些参数。"))?;
    let dir = storage::validate_data_dir(dir)?;
    let mut servers = SERVERS.lock().map_err(|_| unavailable())?;
    match action {
        Control::Im {} => Err(ApiError::new(
            "IM_DISABLED",
            "IM 尚无已验证的渠道身份及原始投递 ID。",
        )),
        Control::Status {} => Ok(match servers.get(&dir) {
            Some(server) if server.state.alive.load(Ordering::Acquire) => json!({
                "ok":true, "enabled":true, "imEnabled":false, "origin":server.state.origin,
                "proxySeen":server.state.proxy_seen.load(Ordering::Acquire),
            }),
            _ => closed(),
        }),
        Control::Close {} => {
            if let Some(server) = servers.remove(&dir) {
                server.close();
            }
            Ok(closed())
        }
        Control::Open {} => {
            if let Some(server) = servers.remove(&dir) {
                server.close();
            }
            let (server, code) = start(&dir)?;
            let reply = json!({"ok":true, "enabled":true, "imEnabled":false,
                "origin":server.state.origin, "proxySeen":false, "loginCode":code,
                "expiresInSeconds":LOGIN_TTL.as_secs()});
            servers.insert(dir, server);
            Ok(reply)
        }
    }
}

pub fn shutdown(dir: &Path) {
    if let Ok(mut servers) = SERVERS.lock() {
        if let Some(server) = servers.remove(dir) {
            server.close();
        }
    }
}

fn closed() -> Value {
    json!({"ok":true, "enabled":false, "imEnabled":false})
}

fn unavailable() -> ApiError {
    ApiError::new("WEBUI_UNAVAILABLE", "WebUI 未开启：本地安全入口不可用。")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProxyConfig {
    origin: String,
    proxy_key: String,
}

fn owner(meta: &Metadata, mode: u32) -> bool {
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o7777 == mode
}

fn private_file(file: &File) -> io::Result<()> {
    let meta = file.metadata()?;
    if meta.is_file() && meta.nlink() == 1 && owner(&meta, 0o600) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "not a private owner file",
        ))
    }
}

fn read_config(dir: &Path) -> ApiResult<ProxyConfig> {
    let invalid = || {
        ApiError::new("WEBUI_PROXY_REQUIRED", "WebUI 未开启：需要合规的 0600 webui-proxy.json 和可信 HTTPS 反代。请见 docs/webui.md。")
    };
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(dir.join("webui-proxy.json"))
        .map_err(|_| invalid())?;
    private_file(&file).map_err(|_| invalid())?;
    let mut bytes = Vec::new();
    file.take(4097)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    let config: ProxyConfig = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if bytes.len() > 4096
        || authority(&config.origin).is_none()
        || !hex_secret(config.proxy_key.as_bytes())
    {
        return Err(invalid());
    }
    Ok(config)
}

fn authority(origin: &str) -> Option<&str> {
    let host_port = origin.strip_prefix("https://")?;
    let host = match host_port.split_once(':') {
        Some((host, port)) => {
            let parsed: u16 = port.parse().ok()?;
            if parsed == 0 || parsed == 443 || parsed.to_string() != port {
                return None;
            }
            host
        }
        None => host_port,
    };
    if host.len() > 253
        || !host.contains('.')
        || host.split('.').any(|part| {
            part.is_empty()
                || part.len() > 63
                || part.starts_with('-')
                || part.ends_with('-')
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
    {
        return None;
    }
    Some(host_port)
}

fn hex_secret(secret: &[u8]) -> bool {
    secret.len() == 64
        && secret
            .iter()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn new_secret() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    // getentropy fills all 32 bytes from the OS RNG or returns an error.
    if unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    const HEX: &[u8] = b"0123456789abcdef";
    Ok(bytes
        .into_iter()
        .flat_map(|b| {
            [
                HEX[(b >> 4) as usize] as char,
                HEX[(b & 15) as usize] as char,
            ]
        })
        .collect())
}

fn digest(bytes: &[u8]) -> SecretHash {
    Sha256::digest(bytes).into()
}

fn matches_secret(value: &[u8], expected: &SecretHash) -> bool {
    hex_secret(value) && bool::from(digest(value).ct_eq(expected))
}

struct Lease {
    hash: SecretHash,
    expires: Instant,
}

impl Lease {
    fn new(secret: &str, ttl: Duration) -> Self {
        Self {
            hash: digest(secret.as_bytes()),
            expires: Instant::now() + ttl,
        }
    }

    fn matches(&self, value: &[u8]) -> bool {
        Instant::now() < self.expires && matches_secret(value, &self.hash)
    }
}

#[derive(Default)]
struct Budget(VecDeque<Instant>);

impl Budget {
    fn take(&mut self, max: usize) -> bool {
        let now = Instant::now();
        while self
            .0
            .front()
            .is_some_and(|start| now.duration_since(*start) >= WINDOW)
        {
            self.0.pop_front();
        }
        if self.0.len() >= max {
            return false;
        }
        self.0.push_back(now);
        true
    }
}

#[derive(Default)]
struct Auth {
    login: Option<Lease>,
    session: Option<Lease>,
    login_rate: Budget,
    read_rate: Budget,
    send_rate: Budget,
    stop_rate: Budget,
}

struct Gateway {
    dir: PathBuf,
    origin: String,
    proxy_hash: SecretHash,
    alive: AtomicBool,
    proxy_seen: AtomicBool,
    auth: Mutex<Auth>,
    connections: Mutex<HashMap<usize, Arc<UnixStream>>>,
    audit: Mutex<File>,
    deny_audit: Mutex<Budget>,
}

impl Gateway {
    fn audit(&self, event: &'static str, result: &'static str) -> io::Result<()> {
        let mut file = self
            .audit
            .lock()
            .map_err(|_| io::Error::other("audit lock unavailable"))?;
        writeln!(
            file,
            "{{\"atMs\":{},\"source\":\"webui\",\"event\":\"{event}\",\"result\":\"{result}\"}}",
            crate::now_ms()
        )?;
        file.sync_data()
    }

    fn audit_denial(&self, error: HttpError) {
        if self
            .deny_audit
            .lock()
            .is_ok_and(|mut budget| budget.take(12))
        {
            let _ = self.audit("request", error.code);
        }
    }
}

struct Server {
    state: Arc<Gateway>,
    listener: JoinHandle<()>,
}

impl Server {
    fn close(self) {
        self.state.alive.store(false, Ordering::Release);
        if let Ok(streams) = self.state.connections.lock() {
            for stream in streams.values() {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
        self.listener.thread().unpark();
        let _ = self.listener.join();
        let _ = self.state.audit("gateway.close", "ok");
    }
}

struct BoundSocket {
    path: PathBuf,
    inode: (u64, u64),
}

impl Drop for BoundSocket {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|meta| {
            meta.file_type().is_socket() && (meta.dev(), meta.ino()) == self.inode
        }) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn start(dir: &Path) -> ApiResult<(Server, String)> {
    let root = fs::symlink_metadata(dir).map_err(|_| unavailable())?;
    if !root.is_dir() || !owner(&root, 0o700) {
        return Err(unavailable());
    }
    let config = read_config(dir)?;
    let code = new_secret().map_err(|_| unavailable())?;
    let audit = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(dir.join("webui-audit.jsonl"))
        .map_err(|_| unavailable())?;
    private_file(&audit).map_err(|_| unavailable())?;
    let state = Arc::new(Gateway {
        dir: dir.to_path_buf(),
        origin: config.origin,
        proxy_hash: digest(config.proxy_key.as_bytes()),
        alive: AtomicBool::new(true),
        proxy_seen: AtomicBool::new(false),
        auth: Mutex::new(Auth {
            login: Some(Lease::new(&code, LOGIN_TTL)),
            ..Auth::default()
        }),
        connections: Mutex::default(),
        audit: Mutex::new(audit),
        deny_audit: Mutex::default(),
    });
    let path = dir.join(SOCKET);
    // A leftover socket is never unlinked automatically; it might belong to a live daemon.
    let listener = UnixListener::bind(&path).map_err(|_| unavailable())?;
    let meta = fs::symlink_metadata(&path).map_err(|_| unavailable())?;
    let bound = BoundSocket {
        path,
        inode: (meta.dev(), meta.ino()),
    };
    os_proc::set_mode(&bound.path, 0o600).map_err(|_| unavailable())?;
    os_proc::set_cloexec(listener.as_raw_fd()).map_err(|_| unavailable())?;
    listener.set_nonblocking(true).map_err(|_| unavailable())?;
    state
        .audit("gateway.open", "ok")
        .map_err(|_| unavailable())?;
    let worker = Arc::clone(&state);
    let listener = thread::Builder::new()
        .name("swarmbot-webui".into())
        .spawn(move || {
            let _bound = bound;
            accept_connections(listener, &worker);
            worker.alive.store(false, Ordering::Release);
        })
        .map_err(|_| unavailable())?;
    Ok((Server { state, listener }, code))
}

struct Connection(Arc<Gateway>, usize);

impl Drop for Connection {
    fn drop(&mut self) {
        if let Ok(mut connections) = self.0.connections.lock() {
            connections.remove(&self.1);
        }
    }
}

fn accept_connections(listener: UnixListener, state: &Arc<Gateway>) {
    let mut id = 0usize;
    while state.alive.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                if os_proc::verify_peer_same_uid(&stream).is_err()
                    || os_proc::set_cloexec(stream.as_raw_fd()).is_err()
                    || stream.set_nonblocking(false).is_err()
                {
                    continue;
                }
                let stream = Arc::new(stream);
                let Ok(mut open) = state.connections.lock() else {
                    return;
                };
                if open.len() >= MAX_CONNECTIONS || !state.alive.load(Ordering::Acquire) {
                    continue;
                }
                id = id.wrapping_add(1);
                open.insert(id, Arc::clone(&stream));
                drop(open);
                let guard = Connection(Arc::clone(state), id);
                let _ = thread::Builder::new().spawn(move || {
                    let guard = guard;
                    serve(&guard.0, &stream);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::park_timeout(Duration::from_millis(25))
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

#[derive(Clone, Copy)]
struct HttpError {
    status: u16,
    code: &'static str,
}

type HttpResult<T> = Result<T, HttpError>;
const INVALID: HttpError = HttpError {
    status: 400,
    code: "INVALID_REQUEST",
};
const FORBIDDEN: HttpError = HttpError {
    status: 403,
    code: "FORBIDDEN",
};
const UNAUTH: HttpError = HttpError {
    status: 401,
    code: "LOGIN_REQUIRED",
};
const NOT_FOUND: HttpError = HttpError {
    status: 404,
    code: "NOT_FOUND",
};
const TOO_LARGE: HttpError = HttpError {
    status: 413,
    code: "REQUEST_TOO_LARGE",
};
const BUSY: HttpError = HttpError {
    status: 429,
    code: "RATE_LIMIT",
};
const UNAVAILABLE: HttpError = HttpError {
    status: 503,
    code: "UNAVAILABLE",
};

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&[u8]> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_slice())
    }

    fn session(&self) -> Option<&[u8]> {
        let cookies = self.header("cookie")?;
        let mut session = None;
        for pair in cookies.split(|&b| b == b';') {
            let pair = pair.trim_ascii();
            if let Some(key) = pair
                .strip_prefix(COOKIE.as_bytes())
                .and_then(|tail| tail.strip_prefix(b"="))
            {
                if session.replace(key).is_some() {
                    return None;
                }
            }
        }
        session
    }

    fn json<T: DeserializeOwned>(&self) -> HttpResult<T> {
        if self.header("content-type") != Some(b"application/json") {
            return Err(INVALID);
        }
        serde_json::from_slice(&self.body).map_err(|_| INVALID)
    }
}

fn read_more(mut stream: &UnixStream, buf: &mut [u8], deadline: Instant) -> HttpResult<usize> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(INVALID);
    }
    stream
        .set_read_timeout(Some(remaining))
        .map_err(|_| INVALID)?;
    let n = stream.read(buf).map_err(|_| INVALID)?;
    if n == 0 {
        return Err(INVALID);
    }
    Ok(n)
}

fn read_request(stream: &UnixStream, state: &Gateway) -> HttpResult<Request> {
    let deadline = Instant::now() + IO_BUDGET;
    let mut head = [0u8; MAX_HEAD];
    let mut used = 0;
    let (mut request, offset, length) = loop {
        if used == MAX_HEAD {
            return Err(TOO_LARGE);
        }
        used += read_more(stream, &mut head[used..], deadline)?;
        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut parser = httparse::Request::new(&mut headers);
        let httparse::Status::Complete(offset) =
            parser.parse(&head[..used]).map_err(|_| INVALID)?
        else {
            continue;
        };
        let mut request = Request {
            method: parser.method.ok_or(INVALID)?.to_owned(),
            target: parser.path.ok_or(INVALID)?.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        if parser.version != Some(1)
            || !request.target.starts_with('/')
            || request.target.len() > 4096
            || !matches!(request.method.as_str(), "GET" | "POST")
            || !head[..offset].ends_with(b"\r\n\r\n")
        {
            return Err(INVALID);
        }
        for header in parser.headers {
            if request.header(header.name).is_some()
                || matches!(
                    header.name.to_ascii_lowercase().as_str(),
                    "transfer-encoding" | "expect" | "upgrade"
                )
            {
                return Err(INVALID);
            }
            request
                .headers
                .push((header.name.to_owned(), header.value.to_vec()));
        }
        let authority = state.origin.strip_prefix("https://").ok_or(FORBIDDEN)?;
        if request.header("host") != Some(authority.as_bytes())
            || request.header("x-swarm-proxy-proto") != Some(b"https")
            || !request
                .header("x-swarm-proxy-key")
                .is_some_and(|key| matches_secret(key, &state.proxy_hash))
        {
            return Err(FORBIDDEN);
        }
        let origin = request.header("origin");
        if (origin.is_some() || request.method == "POST") && origin != Some(state.origin.as_bytes())
        {
            return Err(FORBIDDEN);
        }
        state.proxy_seen.store(true, Ordering::Release);
        let length = match request.header("content-length") {
            Some(raw) if !raw.is_empty() && raw.iter().all(u8::is_ascii_digit) => {
                std::str::from_utf8(raw)
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or(TOO_LARGE)?
            }
            None if request.method == "GET" => 0,
            _ => return Err(INVALID),
        };
        if length > MAX_REQUEST_BYTES {
            return Err(TOO_LARGE);
        }
        if (request.method == "GET" && length != 0) || used - offset > length {
            return Err(INVALID);
        }
        break (request, offset, length);
    };
    request.body.resize(length, 0);
    let mut obtained = used - offset;
    request.body[..obtained].copy_from_slice(&head[offset..used]);
    while obtained < length {
        obtained += read_more(stream, &mut request.body[obtained..], deadline)?;
    }
    Ok(request)
}

struct Response {
    status: u16,
    media: &'static str,
    body: Vec<u8>,
    cookie: Option<String>,
    auth: Option<SecretHash>,
}

impl Response {
    fn asset(media: &'static str, body: &'static str) -> Self {
        Self {
            status: 200,
            media,
            body: body.as_bytes().to_vec(),
            cookie: None,
            auth: None,
        }
    }

    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            media: "application/json",
            body: body.to_string().into_bytes(),
            cookie: None,
            auth: None,
        }
    }

    fn session_cookie(&mut self, secret: &str, max_age: u64) {
        self.cookie = Some(format!(
            "{COOKIE}={secret}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age={max_age}"
        ));
    }

    fn write(&self, mut stream: &UnixStream) -> io::Result<()> {
        let reason = match self.status {
            200 => "OK",
            202 => "Accepted",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            409 => "Conflict",
            413 => "Content Too Large",
            422 => "Unprocessable Content",
            429 => "Too Many Requests",
            _ => "Service Unavailable",
        };
        let mut head = format!("HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'\r\n", self.status, self.media, self.body.len());
        if let Some(value) = &self.cookie {
            head.push_str(&format!("Set-Cookie: {value}\r\n"));
        }
        if self.status == 429 {
            head.push_str("Retry-After: 60\r\n");
        }
        head.push_str("\r\n");
        let deadline = Instant::now() + IO_BUDGET;
        for mut bytes in [head.as_bytes(), &self.body] {
            while !bytes.is_empty() {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                stream.set_write_timeout(Some(left))?;
                let n = stream.write(bytes)?;
                if n == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                bytes = &bytes[n..];
            }
        }
        Ok(())
    }
}

fn serve(state: &Gateway, stream: &UnixStream) {
    let response = read_request(stream, state)
        .and_then(|req| route(state, &req))
        .and_then(|resp| {
            if resp.body.len() > MAX_RESPONSE_BYTES {
                Err(UNAVAILABLE)
            } else {
                Ok(resp)
            }
        });
    if !state.alive.load(Ordering::Acquire) {
        return;
    }
    let response = match response {
        Ok(response) => response,
        Err(error) => {
            state.audit_denial(error);
            Response::json(
                error.status,
                json!({"ok":false,"code":error.code,"requestId":crate::new_uuid()}),
            )
        }
    };
    if let Some(hash) = response.auth {
        let Ok(auth) = state.auth.lock() else { return };
        if !state.alive.load(Ordering::Acquire)
            || !auth.session.as_ref().is_some_and(|lease| {
                Instant::now() < lease.expires && bool::from(lease.hash.ct_eq(&hash))
            })
        {
            return;
        }
        let _ = response.write(stream);
    } else {
        let _ = response.write(stream);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    code: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SendMessage {
    client_message_id: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

fn require_session(state: &Gateway, req: &Request, auth: &Auth) -> HttpResult<SecretHash> {
    if !state.alive.load(Ordering::Acquire) {
        return Err(UNAVAILABLE);
    }
    let cookie = req.session().ok_or(UNAUTH)?;
    auth.session
        .as_ref()
        .filter(|session| session.matches(cookie))
        .map(|lease| lease.hash)
        .ok_or(UNAUTH)
}

fn route(state: &Gateway, req: &Request) -> HttpResult<Response> {
    if !state.alive.load(Ordering::Acquire) {
        return Err(UNAVAILABLE);
    }
    if req.method == "GET" {
        match req.target.as_str() {
            "/" => {
                return Ok(Response::asset(
                    "text/html; charset=utf-8",
                    include_str!("access/index.html"),
                ))
            }
            "/app.js" => {
                return Ok(Response::asset(
                    "text/javascript; charset=utf-8",
                    include_str!("access/app.js"),
                ))
            }
            "/style.css" => {
                return Ok(Response::asset(
                    "text/css; charset=utf-8",
                    include_str!("access/style.css"),
                ))
            }
            _ => {}
        }
    }
    let target = req
        .target
        .strip_prefix(PREFIX)
        .filter(|s| s.starts_with('/'))
        .ok_or(NOT_FOUND)?;
    if req.header("x-swarm-ui") != Some(b"1") {
        return Err(FORBIDDEN);
    }
    let mut auth = state.auth.lock().map_err(|_| UNAVAILABLE)?;
    if req.method == "POST" && target == "/login" {
        let login: Login = req.json()?;
        if !auth.login_rate.take(6) {
            return Err(BUSY);
        }
        if !auth
            .login
            .as_ref()
            .is_some_and(|lease| lease.matches(login.code.as_bytes()))
        {
            return Err(UNAUTH);
        }
        let secret = new_secret().map_err(|_| UNAVAILABLE)?;
        state
            .audit("session.login", "ok")
            .map_err(|_| UNAVAILABLE)?;
        auth.login = None;
        let lease = Lease::new(&secret, SESSION_TTL);
        let mut response = Response::json(200, json!({"ok":true}));
        response.session_cookie(&secret, SESSION_TTL.as_secs());
        response.auth = Some(lease.hash);
        auth.session = Some(lease);
        return Ok(response);
    }
    let hash = require_session(state, req, &auth)?;
    if req.method == "POST" && target == "/logout" {
        let _: Empty = req.json()?;
        auth.session = None;
        let _ = state.audit("session.logout", "ok");
        let mut response = Response::json(200, json!({"ok":true}));
        response.session_cookie("", 0);
        return Ok(response);
    }
    let (path, query) = target
        .split_once('?')
        .map_or((target, None), |(p, q)| (p, Some(q)));
    let parts = path
        .strip_prefix('/')
        .ok_or(NOT_FOUND)?
        .split('/')
        .collect::<Vec<_>>();
    let (status, value) = match (req.method.as_str(), parts.as_slice()) {
        ("GET", _) => {
            if !auth.read_rate.take(120) {
                return Err(BUSY);
            }
            drop(auth);
            (200, read_api(&state.dir, &parts, query)?)
        }
        ("POST", ["groups", group, "turns"]) if query.is_none() && valid_id(group) => {
            let msg: SendMessage = req.json()?;
            if !valid_id(&msg.client_message_id) {
                return Err(INVALID);
            }
            if !auth.send_rate.take(12) {
                return Err(BUSY);
            }
            state
                .audit("turn.submit", "requested")
                .map_err(|_| UNAVAILABLE)?;
            let body = encode(&SubmitTurnReq {
                group_id: (*group).into(),
                client_message_id: msg.client_message_id,
                text: msg.text,
                mentions: None,
                attachments: None,
                comparison: None,
            })?;
            if body.to_string().len() > MAX_REQUEST_BYTES - 256 {
                return Err(TOO_LARGE);
            }
            // This check commits authorization; revocation doesn't cancel operations already handed off.
            require_session(state, req, &auth)?;
            drop(auth);
            let response: SubmitTurnResp = backend(&state.dir, "WebSubmitTurn", body)?;
            (202, encode(&response)?)
        }
        ("POST", ["groups", group, "turns", turn, "stop"])
            if query.is_none() && valid_id(group) && valid_id(turn) =>
        {
            let _: Empty = req.json()?;
            if !auth.stop_rate.take(12) {
                return Err(BUSY);
            }
            let _ = state.audit("turn.stop", "requested");
            require_session(state, req, &auth)?;
            drop(auth);
            let response: StopTurnResp = backend(
                &state.dir,
                "WebStopTurn",
                json!({"groupId":group, "turnId":turn}),
            )?;
            (
                if response.status == "stopping" {
                    202
                } else {
                    200
                },
                encode(&response)?,
            )
        }
        _ => return Err(NOT_FOUND),
    };
    let mut response = Response::json(status, value);
    response.auth = Some(hash);
    Ok(response)
}

fn valid_id(id: &str) -> bool {
    id.len() == 36 && Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
}

fn valid_seq(seq: &str) -> bool {
    seq.parse::<i64>()
        .is_ok_and(|n| n > 0 && n.to_string() == seq)
}

fn encode<T: serde::Serialize>(value: &T) -> HttpResult<Value> {
    serde_json::to_value(value).map_err(|_| UNAVAILABLE)
}

fn backend<T: DeserializeOwned>(dir: &Path, op: &'static str, body: Value) -> HttpResult<T> {
    let value = runtime::call_uds(dir, op, body).map_err(|_| UNAVAILABLE)?;
    if value["ok"].as_bool() != Some(true) {
        return Err(match value["code"].as_str() {
            Some("NOT_FOUND") => NOT_FOUND,
            Some("IDEMPOTENCY_CONFLICT") => HttpError {
                status: 409,
                code: "IDEMPOTENCY_CONFLICT",
            },
            Some(
                "EMPTY_MESSAGE"
                | "MESSAGE_TOO_LONG"
                | "INVALID_MENTION"
                | "AMBIGUOUS_MENTION"
                | "INVALID_REQUEST"
                | "INVALID_CLIENT_MESSAGE_ID",
            ) => HttpError {
                status: 422,
                code: "INVALID_MESSAGE",
            },
            Some("EXECUTION_GUARD_UNAVAILABLE" | "CAPABILITY_NOT_ENABLED") => HttpError {
                status: 403,
                code: "EXECUTION_DISABLED",
            },
            Some("STOP_OUTCOME_UNKNOWN") => HttpError {
                status: 503,
                code: "STOP_OUTCOME_UNKNOWN",
            },
            Some("BUSY") => BUSY,
            _ => UNAVAILABLE,
        });
    }
    serde_json::from_value(value).map_err(|_| UNAVAILABLE)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct History {
    items: Vec<MessageView>,
    next_cursor: Option<String>,
    truncated: bool,
    revision: String,
}

fn present_turn(turn: &TurnSummaryView) -> Value {
    json!({"id":turn.id, "status":turn.status, "triggerMode":turn.trigger_mode, "userMessageSeq":turn.user_message_seq})
}

fn read_api(dir: &Path, parts: &[&str], query: Option<&str>) -> HttpResult<Value> {
    match parts {
        ["groups"] if query.is_none() => {
            let response: ListGroupsResp = backend(dir, "ListGroups", json!({}))?;
            encode(&response)
        }
        ["groups", group, "snapshot"] if valid_id(group) => {
            let mut req = ReadSnapshotReq {
                group_id: (*group).into(),
                turn_id: None,
                watch_seqs: None,
                limit: Some(MESSAGE_PAGE),
            };
            if let Some(query) = query {
                for field in query.split('&') {
                    let (key, value) = field.split_once('=').ok_or(INVALID)?;
                    match key {
                        "turnId" if req.turn_id.is_none() && valid_id(value) => {
                            req.turn_id = Some(value.to_owned());
                        }
                        "watchSeqs" if req.watch_seqs.is_none() => {
                            let seqs: Vec<_> = value.split(',').collect();
                            if seqs.len() > MESSAGE_PAGE || !seqs.iter().all(|seq| valid_seq(seq)) {
                                return Err(INVALID);
                            }
                            req.watch_seqs = Some(seqs.into_iter().map(str::to_owned).collect());
                        }
                        _ => return Err(INVALID),
                    }
                }
            }
            let mut snapshot: ReadSnapshotResp = backend(dir, "ReadSnapshot", encode(&req)?)?;
            for msg in snapshot
                .recent_messages
                .iter_mut()
                .chain(&mut snapshot.watched_messages)
            {
                msg.sender_model = None;
                msg.attachments.clear();
            }
            let selected = snapshot.selected_turn.map(|selected| json!({
                "turn":present_turn(&selected.turn), "dispatches":selected.dispatches,
                "runs":selected.runs.into_iter().map(|run| json!({
                    "runId":run.run_id, "dispatchId":run.dispatch_id, "botId":run.bot_id,
                    "rootRunId":run.root_run_id, "epoch":run.admitted_epoch, "stage":run.process_stage,
                    "status":run.terminal_receipt.map(|receipt| receipt.status),
                    "drain":run.drain_receipt.map(|receipt| receipt.verdict),
                })).collect::<Vec<_>>(),
            }));
            Ok(
                json!({"ok":true, "group":snapshot.group, "revision":snapshot.revision,
                "latestSeq":snapshot.latest_seq, "selectedTurn":selected,
                "activeTurns":snapshot.active_turns.iter().map(present_turn).collect::<Vec<_>>(),
                "recentTurns":snapshot.recent_turns.iter().map(present_turn).collect::<Vec<_>>(),
                "recentMessages":snapshot.recent_messages, "watchedMessages":snapshot.watched_messages}),
            )
        }
        ["groups", group, "messages"] if valid_id(group) => {
            let mut body = json!({"groupId":group, "limit":MESSAGE_PAGE});
            if let Some(q) = query {
                let (key, seq) = q.split_once('=').ok_or(INVALID)?;
                if !matches!(key, "beforeSeq" | "afterSeq" | "seq") || !valid_seq(seq) {
                    return Err(INVALID);
                }
                body[key] = json!(seq);
            }
            let mut history: History = backend(dir, "ReadHistory", body)?;
            for msg in &mut history.items {
                msg.sender_model = None;
                msg.attachments.clear();
            }
            Ok(
                json!({"ok":true,"items":history.items,"nextCursor":history.next_cursor,"truncated":history.truncated,"revision":history.revision}),
            )
        }
        _ => Err(NOT_FOUND),
    }
}
