//! Hardened, zero-dependency `std::net::TcpListener` HTTP/1.1 loopback bridge & static
//! asset server exposing the exact v1 `docs/desktop-ipc-contract.md` API.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use vasn_desktop_lib::core::{
    self, AddCustomProtocolRequest, ApiError, AppState, CompileSourcesRequest, DecodePduRequest,
    DeleteCustomProtocolRequest, DeleteProfileRequest, EncodeAndTraceRequest, GenerateRustRequest,
    InspectIrRequest, LoadLocalPathsRequest, LoadProtocolRequest, ReadHexFileRequest,
    SaveProfileRequest, UserConfigDto,
};

const DEFAULT_PORT: u16 = 1421;
const VITE_DEV_PORT: u16 = 1420;
const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const INITIAL_BODY_CAP: usize = 64 * 1024;
const MAX_ACTIVE_CONNS: usize = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const HTML_CSP: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self'; img-src 'self' data:; connect-src 'self'";

#[derive(Clone, Debug)]
struct BridgeConfig {
    port: u16,
    dist_dir: PathBuf,
    allow_local_fs: bool,
}

#[derive(Clone)]
struct ServerContext {
    state: Arc<AppState>,
    canonical_dist: Option<Arc<PathBuf>>,
    listen_port: u16,
    allow_local_fs: bool,
}

struct ConnGuard {
    counter: Arc<AtomicUsize>,
}

impl ConnGuard {
    fn try_acquire(counter: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        let mut cur = counter.load(Ordering::Acquire);
        loop {
            if cur >= limit {
                return None;
            }
            match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    return Some(Self {
                        counter: Arc::clone(counter),
                    });
                }
                Err(actual) => cur = actual,
            }
        }
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

fn parse_args() -> Result<BridgeConfig, String> {
    let mut port = DEFAULT_PORT;
    let mut dist_dir = PathBuf::from("../dist");
    let mut allow_local_fs = false;
    let args: Vec<String> = env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                i += 1;
                let val = args.get(i).ok_or("missing port number after `--port`")?;
                port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid port `{val}`"))?;
            }
            s if s.starts_with("--port=") => {
                let val = s.strip_prefix("--port=").unwrap_or("");
                port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid port `{val}`"))?;
            }
            "--dist" => {
                i += 1;
                let val = args.get(i).ok_or("missing directory path after `--dist`")?;
                dist_dir = PathBuf::from(val);
            }
            s if s.starts_with("--dist=") => {
                dist_dir = PathBuf::from(s.strip_prefix("--dist=").unwrap_or(""));
            }
            "--allow-local-fs" => {
                allow_local_fs = true;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: vasn_web_bridge [--port <PORT>] [--dist <DIR>] [--allow-local-fs]\n\
                     Default: --port {DEFAULT_PORT} --dist ../dist (local FS endpoints disabled)"
                );
                std::process::exit(0);
            }
            other => {
                return Err(format!("unknown argument `{other}`"));
            }
        }
        i += 1;
    }
    Ok(BridgeConfig {
        port,
        dist_dir,
        allow_local_fs,
    })
}

fn main() {
    let cfg = match parse_args() {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("vasn_web_bridge: {msg}");
            std::process::exit(2);
        }
    };

    let listener = match TcpListener::bind(("127.0.0.1", cfg.port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!(
                "vasn_web_bridge: failed to bind 127.0.0.1:{}: {e}",
                cfg.port
            );
            std::process::exit(1);
        }
    };
    let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(cfg.port);
    let canonical_dist = fs::canonicalize(&cfg.dist_dir).ok().map(Arc::new);
    let state = Arc::new(AppState::new());
    if let Err(err) = state.init_user_store(None) {
        eprintln!("vasn_web_bridge: warning initializing ~/.vasn user store: {err}");
    }
    let ctx = ServerContext {
        state,
        canonical_dist,
        listen_port: bound_port,
        allow_local_fs: cfg.allow_local_fs,
    };
    let active_conns = Arc::new(AtomicUsize::new(0));

    println!("VASN_WEB_BRIDGE_READY http://127.0.0.1:{bound_port}");
    let _ = io::stdout().flush();

    for incoming in listener.incoming() {
        match incoming {
            Ok(mut stream) => {
                let Some(guard) = ConnGuard::try_acquire(&active_conns, MAX_ACTIVE_CONNS) else {
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let err = ApiError::new(
                        "SERVICE_UNAVAILABLE",
                        "too many concurrent connections",
                    );
                    let _ = write_api_error(&mut stream, &err, None);
                    continue;
                };
                let conn_ctx = ctx.clone();
                thread::spawn(move || {
                    let _guard = guard;
                    let _ = handle_connection(stream, &conn_ctx);
                });
            }
            Err(e) => {
                eprintln!("vasn_web_bridge accept error: {e}");
            }
        }
    }
}

#[derive(Debug)]
struct HttpRequest {
    method: String,
    target: String,
    version: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

enum LineReadError {
    TooLong,
    Invalid(&'static str),
    Io(io::Error),
}

/// Reads a single `\n`-terminated line strictly capped at `max_bytes` bytes.
/// Stops immediately after `max_bytes + 1` bytes even if no `\n` is present.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, LineReadError> {
    let mut buf = Vec::with_capacity(max_bytes.min(512));
    let n = reader
        .by_ref()
        .take((max_bytes.saturating_add(1)) as u64)
        .read_until(b'\n', &mut buf)
        .map_err(LineReadError::Io)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(LineReadError::TooLong);
    }
    if !buf.ends_with(b"\n") {
        return Err(LineReadError::Invalid("unterminated HTTP line"));
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|_| LineReadError::Invalid("non-UTF-8 HTTP header/request line"))
}

fn read_http_request<R: BufRead>(reader: &mut R) -> Result<Option<HttpRequest>, ApiError> {
    let request_line = match read_bounded_line(reader, MAX_REQUEST_LINE_BYTES) {
        Ok(Some(line)) => line,
        Ok(None) => return Ok(None),
        Err(LineReadError::TooLong) => {
            return Err(ApiError::new("BAD_REQUEST", "HTTP request line too long"));
        }
        Err(LineReadError::Invalid(msg)) => {
            return Err(ApiError::new("BAD_REQUEST", msg));
        }
        Err(LineReadError::Io(e)) => {
            return Err(ApiError::with_detail(
                "BAD_REQUEST",
                "failed to read request line",
                e.to_string(),
            ));
        }
    };

    let parts: Vec<&str> = request_line
        .trim_end_matches(['\r', '\n'])
        .split_whitespace()
        .collect();
    if parts.len() != 3 {
        return Err(ApiError::new(
            "BAD_REQUEST",
            "malformed HTTP request line (expected METHOD TARGET HTTP/1.x)",
        ));
    }
    let method = parts[0].to_owned();
    let target = parts[1].to_owned();
    let version = parts[2].to_owned();
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(ApiError::new(
            "BAD_REQUEST",
            format!("unsupported HTTP version `{version}`"),
        ));
    }

    let mut headers = HashMap::new();
    let mut header_bytes = request_line.len();
    loop {
        let remaining = MAX_HEADER_BYTES.saturating_sub(header_bytes);
        let line = match read_bounded_line(reader, remaining) {
            Ok(Some(l)) => l,
            Ok(None) => {
                return Err(ApiError::new(
                    "BAD_REQUEST",
                    "unexpected EOF before end of HTTP headers",
                ));
            }
            Err(LineReadError::TooLong) => {
                return Err(ApiError::new(
                    "HEADERS_TOO_LARGE",
                    "HTTP headers exceed 64 KiB limit",
                ));
            }
            Err(LineReadError::Invalid(msg)) => {
                return Err(ApiError::new("BAD_REQUEST", msg));
            }
            Err(LineReadError::Io(e)) => {
                return Err(ApiError::with_detail(
                    "BAD_REQUEST",
                    "failed to read HTTP headers",
                    e.to_string(),
                ));
            }
        };
        header_bytes += line.len();
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            return Err(ApiError::new("BAD_REQUEST", "malformed HTTP header line"));
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_owned();
        if key == "content-length" && headers.contains_key("content-length") {
            return Err(ApiError::new(
                "BAD_REQUEST",
                "duplicate Content-Length header",
            ));
        }
        headers.insert(key, val);
    }

    if headers.contains_key("transfer-encoding") {
        return Err(ApiError::new(
            "NOT_IMPLEMENTED",
            "Transfer-Encoding is not supported",
        ));
    }

    let content_length = match headers.get("content-length") {
        Some(raw) => {
            if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ApiError::new(
                    "BAD_REQUEST",
                    format!("invalid Content-Length `{raw}`"),
                ));
            }
            raw.parse::<usize>().map_err(|_| {
                ApiError::new("BAD_REQUEST", format!("invalid Content-Length `{raw}`"))
            })?
        }
        None => 0,
    };

    if content_length > MAX_BODY_BYTES {
        return Err(ApiError::new(
            "PAYLOAD_TOO_LARGE",
            format!("request body ({content_length} bytes) exceeds 4 MiB limit"),
        ));
    }

    let mut body = Vec::with_capacity(content_length.min(INITIAL_BODY_CAP));
    if content_length > 0 {
        reader
            .by_ref()
            .take(content_length as u64)
            .read_to_end(&mut body)
            .map_err(|e| {
                ApiError::with_detail(
                    "BAD_REQUEST",
                    "failed to read request body",
                    e.to_string(),
                )
            })?;
        if body.len() != content_length {
            return Err(ApiError::new(
                "BAD_REQUEST",
                format!(
                    "incomplete request body (expected {content_length} bytes, got {})",
                    body.len()
                ),
            ));
        }
    }

    Ok(Some(HttpRequest {
        method,
        target,
        version,
        headers,
        body,
    }))
}

fn handle_connection(stream: TcpStream, ctx: &ServerContext) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let mut write_stream = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    handle_stream_io(&mut reader, &mut write_stream, ctx)
}

fn handle_stream_io<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    ctx: &ServerContext,
) -> io::Result<()> {
    let req = match read_http_request(reader) {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(()),
        Err(api_err) => return write_api_error(writer, &api_err, None),
    };

    // Enforce Host validation on both GET/HEAD and POST to block DNS rebinding.
    match req.headers.get("host") {
        Some(host) => {
            if !is_allowed_host(host, ctx.listen_port) {
                let err = ApiError::new(
                    "FORBIDDEN_HOST",
                    format!("non-loopback or disallowed Host header rejected: `{host}`"),
                );
                return write_api_error(writer, &err, None);
            }
        }
        None if req.version == "HTTP/1.1" => {
            let err = ApiError::new("BAD_REQUEST", "missing required HTTP/1.1 Host header");
            return write_api_error(writer, &err, None);
        }
        None => {}
    }

    // Enforce strict Origin allowlist (exact listen_port or Vite dev port 1420 only).
    let allowed_origin = match req.headers.get("origin") {
        Some(origin) => {
            if is_allowed_origin(origin, ctx.listen_port) {
                Some(origin.as_str())
            } else {
                let err = ApiError::new(
                    "FORBIDDEN_ORIGIN",
                    format!("disallowed Origin rejected: `{origin}`"),
                );
                return write_api_error(writer, &err, None);
            }
        }
        None => None,
    };

    let path = req
        .target
        .split_once('?')
        .map(|(p, _)| p)
        .unwrap_or(&req.target);

    if req.method == "OPTIONS" {
        return write_response(
            writer,
            204,
            "No Content",
            "text/plain; charset=utf-8",
            0,
            &[],
            allowed_origin,
        );
    }

    if path == "/api/health" && (req.method == "GET" || req.method == "HEAD") {
        let body = format!(
            "{{\"ok\":true,\"version\":\"{}\"}}",
            env!("CARGO_PKG_VERSION")
        );
        let bytes = body.as_bytes();
        return write_response(
            writer,
            200,
            "OK",
            "application/json; charset=utf-8",
            bytes.len(),
            if req.method == "HEAD" { &[] } else { bytes },
            allowed_origin,
        );
    }

    if let Some(cmd) = path.strip_prefix("/api/") {
        if req.method != "POST" {
            let err = ApiError::new("BAD_REQUEST", "API endpoints require POST");
            return write_api_error(writer, &err, allowed_origin);
        }
        return dispatch_api_command(writer, ctx, cmd, &req.body, allowed_origin);
    }

    if req.method == "GET" || req.method == "HEAD" {
        return serve_static(
            writer,
            ctx.canonical_dist.as_deref().map(PathBuf::as_path),
            path,
            req.method == "HEAD",
            allowed_origin,
        );
    }

    let err = ApiError::new("BAD_REQUEST", format!("unsupported method `{}`", req.method));
    write_api_error(writer, &err, allowed_origin)
}

fn dispatch_api_command<W: Write>(
    writer: &mut W,
    ctx: &ServerContext,
    cmd: &str,
    body: &[u8],
    allowed_origin: Option<&str>,
) -> io::Result<()> {
    match cmd {
        "list_protocols" => match ctx.state.list_protocols() {
            Ok(resp) => write_json_ok(writer, &resp, allowed_origin),
            Err(err) => write_api_error(writer, &err, allowed_origin),
        },
        "load_protocol" => {
            handle_json_cmd(writer, body, allowed_origin, |req: LoadProtocolRequest| {
                ctx.state.load_protocol(req)
            })
        }
        "get_user_config" => match ctx.state.get_user_config() {
            Ok(resp) => write_json_ok(writer, &resp, allowed_origin),
            Err(err) => write_api_error(writer, &err, allowed_origin),
        },
        "save_user_config" => {
            handle_json_cmd(writer, body, allowed_origin, |req: UserConfigDto| {
                ctx.state.save_user_config(req)
            })
        }
        "list_profiles" => match ctx.state.list_profiles() {
            Ok(resp) => write_json_ok(writer, &resp, allowed_origin),
            Err(err) => write_api_error(writer, &err, allowed_origin),
        },
        "save_profile" => {
            handle_json_cmd(writer, body, allowed_origin, |req: SaveProfileRequest| {
                ctx.state.save_profile(req)
            })
        }
        "delete_profile" => {
            handle_json_cmd(writer, body, allowed_origin, |req: DeleteProfileRequest| {
                ctx.state.delete_profile(req)
            })
        }
        "add_custom_protocol" => {
            if !ctx.allow_local_fs {
                let err = ApiError::new(
                    "LOCAL_FS_DISABLED",
                    "Local filesystem endpoints are disabled in HTTP bridge mode unless --allow-local-fs is passed",
                );
                return write_api_error(writer, &err, allowed_origin);
            }
            handle_json_cmd(
                writer,
                body,
                allowed_origin,
                |req: AddCustomProtocolRequest| ctx.state.add_custom_protocol(req),
            )
        }
        "delete_custom_protocol" => {
            if !ctx.allow_local_fs {
                let err = ApiError::new(
                    "LOCAL_FS_DISABLED",
                    "Local filesystem endpoints are disabled in HTTP bridge mode unless --allow-local-fs is passed",
                );
                return write_api_error(writer, &err, allowed_origin);
            }
            handle_json_cmd(
                writer,
                body,
                allowed_origin,
                |req: DeleteCustomProtocolRequest| ctx.state.delete_custom_protocol(req),
            )
        }
        "reset_builtin_protocols" => {
            if !ctx.allow_local_fs {
                let err = ApiError::new(
                    "LOCAL_FS_DISABLED",
                    "Local filesystem endpoints are disabled in HTTP bridge mode unless --allow-local-fs is passed",
                );
                return write_api_error(writer, &err, allowed_origin);
            }
            match ctx.state.reset_builtin_protocols() {
                Ok(resp) => write_json_ok(writer, &resp, allowed_origin),
                Err(err) => write_api_error(writer, &err, allowed_origin),
            }
        }
        "read_hex_file" => {
            if !ctx.allow_local_fs {
                let err = ApiError::new(
                    "LOCAL_FS_DISABLED",
                    "Local filesystem endpoints are disabled in HTTP bridge mode unless --allow-local-fs is passed",
                );
                return write_api_error(writer, &err, allowed_origin);
            }
            handle_json_cmd(writer, body, allowed_origin, |req: ReadHexFileRequest| {
                core::read_hex_file(&req.path)
            })
        }
        "save_hex_file" => {
            if !ctx.allow_local_fs {
                let err = ApiError::new(
                    "LOCAL_FS_DISABLED",
                    "Local filesystem endpoints are disabled in HTTP bridge mode unless --allow-local-fs is passed",
                );
                return write_api_error(writer, &err, allowed_origin);
            }
            handle_json_cmd(writer, body, allowed_origin, core::save_hex_file)
        }
        "compile_sources" => {
            handle_json_cmd(writer, body, allowed_origin, |req: CompileSourcesRequest| {
                ctx.state.compile_sources(req)
            })
        }
        "load_local_paths" => {
            if !ctx.allow_local_fs {
                let err = ApiError::new(
                    "LOCAL_FS_DISABLED",
                    "Local filesystem endpoints are disabled in HTTP bridge mode unless --allow-local-fs is passed",
                );
                return write_api_error(writer, &err, allowed_origin);
            }
            handle_json_cmd(writer, body, allowed_origin, |req: LoadLocalPathsRequest| {
                ctx.state.load_local_paths(req)
            })
        }
        "decode_pdu" => handle_json_cmd(writer, body, allowed_origin, |req: DecodePduRequest| {
            core::decode_pdu(&ctx.state, req)
        }),
        "encode_and_trace" => {
            handle_json_cmd(writer, body, allowed_origin, |req: EncodeAndTraceRequest| {
                core::encode_and_trace(&ctx.state, req)
            })
        }
        "inspect_ir" => handle_json_cmd(writer, body, allowed_origin, |req: InspectIrRequest| {
            core::inspect_ir(&ctx.state, req)
        }),
        "generate_rust" => {
            handle_json_cmd(writer, body, allowed_origin, |req: GenerateRustRequest| {
                core::generate_rust(&ctx.state, req)
            })
        }
        "export_rust_file" => {
            if !ctx.allow_local_fs {
                let err = ApiError::new(
                    "LOCAL_FS_DISABLED",
                    "Local filesystem endpoints are disabled in HTTP bridge mode unless --allow-local-fs is passed",
                );
                return write_api_error(writer, &err, allowed_origin);
            }
            handle_json_cmd(writer, body, allowed_origin, core::export_rust_file)
        }
        other => {
            let err = ApiError::new("NOT_FOUND", format!("unknown API command `/api/{other}`"));
            write_api_error(writer, &err, allowed_origin)
        }
    }
}

fn handle_json_cmd<W, Req, Resp, F>(
    writer: &mut W,
    body: &[u8],
    allowed_origin: Option<&str>,
    f: F,
) -> io::Result<()>
where
    W: Write,
    Req: DeserializeOwned,
    Resp: Serialize,
    F: FnOnce(Req) -> Result<Resp, ApiError>,
{
    let req: Req = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            let err = ApiError::with_detail("INVALID_JSON", "invalid JSON request body", e.to_string());
            return write_api_error(writer, &err, allowed_origin);
        }
    };
    match f(req) {
        Ok(resp) => write_json_ok(writer, &resp, allowed_origin),
        Err(err) => write_api_error(writer, &err, allowed_origin),
    }
}

fn serve_static<W: Write>(
    writer: &mut W,
    canonical_dist: Option<&Path>,
    raw_path: &str,
    head_only: bool,
    allowed_origin: Option<&str>,
) -> io::Result<()> {
    let Some(dist_root) = canonical_dist else {
        let msg = b"VASN Web Bridge running (no built frontend dist directory found).\n";
        return write_response(
            writer,
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            msg.len(),
            if head_only { &[] } else { msg },
            allowed_origin,
        );
    };

    let decoded = match percent_decode(raw_path) {
        Some(s) => s,
        None => {
            let err = ApiError::new("BAD_REQUEST", "invalid percent-encoding in URL path");
            return write_api_error(writer, &err, allowed_origin);
        }
    };
    if decoded.contains('\0') {
        let err = ApiError::new("PATH_TRAVERSAL", "NUL byte in URL path");
        return write_api_error(writer, &err, allowed_origin);
    }

    let trimmed = decoded.trim_start_matches('/');
    let rel = if trimmed.is_empty() {
        PathBuf::from("index.html")
    } else {
        let mut clean = PathBuf::new();
        for comp in Path::new(trimmed).components() {
            match comp {
                Component::Normal(part) => clean.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    let err = ApiError::new("PATH_TRAVERSAL", "path traversal rejected");
                    return write_api_error(writer, &err, allowed_origin);
                }
            }
        }
        clean
    };

    let candidate = dist_root.join(&rel);
    let resolved = match fs::canonicalize(&candidate) {
        Ok(p) if p.is_file() => p,
        _ => {
            if rel.extension().is_none() {
                match fs::canonicalize(dist_root.join("index.html")) {
                    Ok(idx) if idx.is_file() => idx,
                    _ => {
                        let msg = b"Not Found\n";
                        return write_response(
                            writer,
                            404,
                            "Not Found",
                            "text/plain; charset=utf-8",
                            msg.len(),
                            if head_only { &[] } else { msg },
                            allowed_origin,
                        );
                    }
                }
            } else {
                let msg = b"Not Found\n";
                return write_response(
                    writer,
                    404,
                    "Not Found",
                    "text/plain; charset=utf-8",
                    msg.len(),
                    if head_only { &[] } else { msg },
                    allowed_origin,
                );
            }
        }
    };

    if !resolved.starts_with(dist_root) {
        let err = ApiError::new("PATH_TRAVERSAL", "resolved path escapes dist directory");
        return write_api_error(writer, &err, allowed_origin);
    }

    let mime = mime_for_path(&resolved);
    if head_only {
        let Ok(meta) = fs::metadata(&resolved) else {
            let msg = b"Not Found\n";
            return write_response(
                writer,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                msg.len(),
                &[],
                allowed_origin,
            );
        };
        let len = usize::try_from(meta.len()).unwrap_or(0);
        return write_response(writer, 200, "OK", mime, len, &[], allowed_origin);
    }

    let data = match fs::read(&resolved) {
        Ok(b) => b,
        Err(_) => {
            let msg = b"Not Found\n";
            return write_response(
                writer,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                msg.len(),
                msg,
                allowed_origin,
            );
        }
    };
    write_response(writer, 200, "OK", mime, data.len(), &data, allowed_origin)
}

fn has_forbidden_header_chars(s: &str) -> bool {
    s.bytes()
        .any(|b| b < 0x20 || b == 0x7f || b.is_ascii_whitespace() || matches!(b, b'?' | b'#'))
}

/// Strictly validates an HTTP `Origin` header against loopback origins on `listen_port` or
/// Vite dev port `1420` only. Rejects control characters, whitespace, paths, queries, fragments,
/// and arbitrary loopback ports.
fn is_allowed_origin(origin: &str, listen_port: u16) -> bool {
    if origin.is_empty() || has_forbidden_header_chars(origin) {
        return false;
    }
    let Some(authority) = origin.strip_prefix("http://") else {
        return false;
    };
    if authority.contains('/') || authority.contains('@') {
        return false;
    }
    is_allowed_loopback_authority(authority, listen_port, false)
}

/// Strictly validates the HTTP `Host` header against loopback authorities on `listen_port` or
/// Vite dev port `1420` (or bare loopback host when `listen_port == 80`).
fn is_allowed_host(host: &str, listen_port: u16) -> bool {
    if host.is_empty() || has_forbidden_header_chars(host) {
        return false;
    }
    if host.contains('/') || host.contains('@') {
        return false;
    }
    is_allowed_loopback_authority(host, listen_port, listen_port == 80)
}

fn is_allowed_loopback_authority(
    authority: &str,
    listen_port: u16,
    allow_bare_default_port: bool,
) -> bool {
    let lower = authority.to_ascii_lowercase();
    let (host, port_opt) = if let Some(rest) = lower.strip_prefix("[::1]") {
        if rest.is_empty() {
            ("[::1]", None)
        } else if let Some(p) = rest.strip_prefix(':') {
            ("[::1]", Some(p))
        } else {
            return false;
        }
    } else if let Some((h, p)) = lower.split_once(':') {
        (h, Some(p))
    } else {
        (lower.as_str(), None)
    };

    if host != "127.0.0.1" && host != "localhost" && host != "[::1]" {
        return false;
    }

    match port_opt {
        Some(port_str) => {
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            let Ok(port) = port_str.parse::<u16>() else {
                return false;
            };
            port == listen_port || port == VITE_DEV_PORT
        }
        None => allow_bare_default_port,
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("wasm") => "application/wasm",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn write_json_ok<W: Write, T: Serialize>(
    writer: &mut W,
    payload: &T,
    allowed_origin: Option<&str>,
) -> io::Result<()> {
    match serde_json::to_vec(payload) {
        Ok(bytes) => write_response(
            writer,
            200,
            "OK",
            "application/json; charset=utf-8",
            bytes.len(),
            &bytes,
            allowed_origin,
        ),
        Err(e) => {
            let err =
                ApiError::with_detail("INTERNAL_ERROR", "JSON serialization failed", e.to_string());
            write_api_error(writer, &err, allowed_origin)
        }
    }
}

fn write_api_error<W: Write>(
    writer: &mut W,
    err: &ApiError,
    allowed_origin: Option<&str>,
) -> io::Result<()> {
    let status = err.http_status();
    let reason = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        422 => "Unprocessable Entity",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let bytes = serde_json::to_vec(err).unwrap_or_else(|_| {
        b"{\"code\":\"INTERNAL_ERROR\",\"message\":\"serialization error\"}".to_vec()
    });
    write_response(
        writer,
        status,
        reason,
        "application/json; charset=utf-8",
        bytes.len(),
        &bytes,
        allowed_origin,
    )
}

fn write_response<W: Write>(
    writer: &mut W,
    status: u16,
    reason: &str,
    content_type: &str,
    content_length: usize,
    body: &[u8],
    allowed_origin: Option<&str>,
) -> io::Result<()> {
    let mut header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {content_length}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n"
    );
    if content_type.starts_with("text/html") {
        header.push_str(&format!("Content-Security-Policy: {HTML_CSP}\r\n"));
    }
    if let Some(origin) = allowed_origin {
        header.push_str(&format!(
            "Access-Control-Allow-Origin: {origin}\r\n\
             Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
             Access-Control-Allow-Headers: Content-Type\r\n\
             Vary: Origin\r\n"
        ));
    }
    header.push_str("\r\n");
    writer.write_all(header.as_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn test_ctx(dist: Option<PathBuf>, allow_local_fs: bool) -> ServerContext {
        ServerContext {
            state: Arc::new(AppState::new()),
            canonical_dist: dist.map(Arc::new),
            listen_port: 1421,
            allow_local_fs,
        }
    }

    fn run_raw_http(raw: &[u8], ctx: &ServerContext) -> String {
        let mut reader = BufReader::new(Cursor::new(raw));
        let mut out = Vec::new();
        handle_stream_io(&mut reader, &mut out, ctx).expect("handle_stream_io");
        String::from_utf8(out).expect("utf8 response")
    }

    #[test]
    fn origin_policy_allows_only_exact_listen_or_vite_dev_port_and_blocks_injection() {
        assert!(is_allowed_origin("http://127.0.0.1:1421", 1421));
        assert!(is_allowed_origin("http://localhost:1421", 1421));
        assert!(is_allowed_origin("http://[::1]:1421", 1421));
        assert!(is_allowed_origin("http://127.0.0.1:1420", 1421));
        assert!(is_allowed_origin("http://localhost:1420", 1421));
        assert!(is_allowed_origin("http://[::1]:1420", 1421));

        // Arbitrary loopback ports MUST be rejected (HIGH-2)
        assert!(!is_allowed_origin("http://127.0.0.1:5173", 1421));
        assert!(!is_allowed_origin("http://localhost:8080", 1421));
        assert!(!is_allowed_origin("http://localhost", 1421));
        assert!(!is_allowed_origin("https://127.0.0.1:1421", 1421));

        // Header injection / path / query / fragment / control chars MUST be rejected
        assert!(!is_allowed_origin("http://127.0.0.1:1421\r\nX-Evil: 1", 1421));
        assert!(!is_allowed_origin("http://127.0.0.1:1421/path", 1421));
        assert!(!is_allowed_origin("http://127.0.0.1:1421?q=1", 1421));
        assert!(!is_allowed_origin("http://127.0.0.1:1421#frag", 1421));
        assert!(!is_allowed_origin("http://127.0.0.1:1421 ", 1421));
        assert!(!is_allowed_origin("https://evil.example.com", 1421));
        assert!(!is_allowed_origin("http://127.0.0.1.evil.com:1421", 1421));
        assert!(!is_allowed_origin("null", 1421));
    }

    #[test]
    fn host_header_blocks_dns_rebinding_on_get_and_post() {
        let ctx = test_ctx(None, false);
        assert!(is_allowed_host("127.0.0.1:1421", 1421));
        assert!(is_allowed_host("localhost:1421", 1421));
        assert!(is_allowed_host("[::1]:1421", 1421));
        assert!(is_allowed_host("127.0.0.1:1420", 1421));
        assert!(is_allowed_host("127.0.0.1", 80));
        assert!(!is_allowed_host("127.0.0.1", 1421));
        assert!(!is_allowed_host("evil.example.com:1421", 1421));
        assert!(!is_allowed_host("127.0.0.1:9999", 1421));

        let get_rebind = b"GET /api/health HTTP/1.1\r\nHost: rebind.attacker.test:1421\r\n\r\n";
        let resp = run_raw_http(get_rebind, &ctx);
        assert!(resp.starts_with("HTTP/1.1 403 Forbidden"), "{resp}");
        assert!(resp.contains("FORBIDDEN_HOST"), "{resp}");

        let post_rebind = b"POST /api/list_protocols HTTP/1.1\r\nHost: evil.com\r\nContent-Length: 2\r\n\r\n{}";
        let resp2 = run_raw_http(post_rebind, &ctx);
        assert!(resp2.starts_with("HTTP/1.1 403 Forbidden"), "{resp2}");
        assert!(resp2.contains("FORBIDDEN_HOST"), "{resp2}");
    }

    #[test]
    fn bounded_line_read_stops_without_newline_and_framing_errors_rejected() {
        // Line without '\n' exceeding max_bytes stops immediately without draining stream
        let endless = vec![b'A'; 1024];
        let mut cursor = BufReader::with_capacity(64, Cursor::new(endless));
        assert!(matches!(
            read_bounded_line(&mut cursor, 32),
            Err(LineReadError::TooLong)
        ));
        // Confirm underlying reader stopped after first 64B chunk and only 33B were consumed
        assert_eq!(cursor.get_ref().position(), 64);
        assert_eq!(cursor.buffer().len(), 64 - 33);

        let ctx = test_ctx(None, false);

        // Request line exceeding 8 KiB without newline -> 400
        let huge_req_line = vec![b'X'; MAX_REQUEST_LINE_BYTES + 128];
        let resp = run_raw_http(&huge_req_line, &ctx);
        assert!(resp.starts_with("HTTP/1.1 400 Bad Request"), "{resp}");

        // Duplicate Content-Length -> 400
        let dup_cl = b"POST /api/list_protocols HTTP/1.1\r\nHost: 127.0.0.1:1421\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}";
        let resp = run_raw_http(dup_cl, &ctx);
        assert!(resp.starts_with("HTTP/1.1 400 Bad Request"), "{resp}");
        assert!(resp.contains("duplicate Content-Length"), "{resp}");

        // Transfer-Encoding -> 501
        let te_req = b"POST /api/list_protocols HTTP/1.1\r\nHost: 127.0.0.1:1421\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
        let resp = run_raw_http(te_req, &ctx);
        assert!(resp.starts_with("HTTP/1.1 501 Not Implemented"), "{resp}");
        assert!(resp.contains("NOT_IMPLEMENTED"), "{resp}");

        // Malformed 2-part request line -> 400
        let bad_line = b"GET /api/health\r\nHost: 127.0.0.1:1421\r\n\r\n";
        let resp = run_raw_http(bad_line, &ctx);
        assert!(resp.starts_with("HTTP/1.1 400 Bad Request"), "{resp}");
    }

    #[test]
    fn local_fs_endpoints_disabled_by_default_and_head_returns_real_content_length_and_csp() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "vasn_web_bridge_test_dist_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&tmp_dir);
        let html = "<!doctype html><html><body>VASN</body></html>";
        fs::write(tmp_dir.join("index.html"), html).expect("write index.html");
        let canonical = fs::canonicalize(&tmp_dir).expect("canonicalize dist");

        let ctx_locked = test_ctx(Some(canonical.clone()), false);

        // Default: export_rust_file and load_local_paths return 403 LOCAL_FS_DISABLED
        let exp_body = r#"{"path":"/tmp/x.rs","content":"// test"}"#;
        let exp_req = format!(
            "POST /api/export_rust_file HTTP/1.1\r\nHost: 127.0.0.1:1421\r\nContent-Length: {}\r\n\r\n{}",
            exp_body.len(),
            exp_body
        );
        let resp = run_raw_http(exp_req.as_bytes(), &ctx_locked);
        assert!(resp.starts_with("HTTP/1.1 403 Forbidden"), "{resp}");
        assert!(resp.contains("LOCAL_FS_DISABLED"), "{resp}");

        let load_body = r#"{"paths":["/tmp/a.asn"]}"#;
        let load_req = format!(
            "POST /api/load_local_paths HTTP/1.1\r\nHost: 127.0.0.1:1421\r\nContent-Length: {}\r\n\r\n{}",
            load_body.len(),
            load_body
        );
        let resp2 = run_raw_http(load_req.as_bytes(), &ctx_locked);
        assert!(resp2.starts_with("HTTP/1.1 403 Forbidden"), "{resp2}");
        assert!(resp2.contains("LOCAL_FS_DISABLED"), "{resp2}");

        // HEAD /index.html returns real Content-Length with empty body + CSP header
        let head_req = b"HEAD /index.html HTTP/1.1\r\nHost: 127.0.0.1:1421\r\n\r\n";
        let head_resp = run_raw_http(head_req, &ctx_locked);
        assert!(head_resp.starts_with("HTTP/1.1 200 OK"), "{head_resp}");
        assert!(
            head_resp.contains(&format!("Content-Length: {}\r\n", html.len())),
            "{head_resp}"
        );
        assert!(
            head_resp.contains(&format!("Content-Security-Policy: {HTML_CSP}\r\n")),
            "{head_resp}"
        );
        let (_, body_part) = head_resp.split_once("\r\n\r\n").expect("header/body split");
        assert!(body_part.is_empty(), "HEAD response must have empty body");

        // ConnGuard enforces cap & releases on drop
        let counter = Arc::new(AtomicUsize::new(0));
        let g1 = ConnGuard::try_acquire(&counter, 2).expect("slot 1");
        let g2 = ConnGuard::try_acquire(&counter, 2).expect("slot 2");
        assert!(ConnGuard::try_acquire(&counter, 2).is_none(), "slot 3 must fail");
        drop(g1);
        assert!(ConnGuard::try_acquire(&counter, 2).is_some(), "slot freed after drop");
        drop(g2);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn percent_decode_and_mime_work() {
        assert_eq!(
            percent_decode("/assets/app%201.js").as_deref(),
            Some("/assets/app 1.js")
        );
        assert_eq!(percent_decode("/bad%2"), None);
        assert_eq!(
            mime_for_path(Path::new("index.html")),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            mime_for_path(Path::new("main.js")),
            "application/javascript; charset=utf-8"
        );
        assert_eq!(
            mime_for_path(Path::new("style.css")),
            "text/css; charset=utf-8"
        );
        assert_eq!(mime_for_path(Path::new("icon.svg")), "image/svg+xml");
        assert_eq!(mime_for_path(Path::new("mod.wasm")), "application/wasm");
    }

    #[test]
    fn profile_endpoints_roundtrip_over_http() {
        let user_dir = std::env::temp_dir().join(format!(
            "vasn_web_bridge_profiles_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&user_dir);
        fs::create_dir_all(&user_dir).expect("create temp user dir");

        let ctx = ServerContext {
            state: Arc::new(AppState::with_user_dir(user_dir.clone(), None)),
            canonical_dist: None,
            listen_port: 1421,
            allow_local_fs: false,
        };

        let list_req =
            b"POST /api/list_profiles HTTP/1.1\r\nHost: 127.0.0.1:1421\r\nContent-Length: 2\r\n\r\n{}";
        let list_resp = run_raw_http(list_req, &ctx);
        assert!(list_resp.starts_with("HTTP/1.1 200 OK"), "{list_resp}");
        assert!(list_resp.contains("\"id\":\"default\""), "{list_resp}");

        let save_body = r#"{"name":"MCU Static","description":"Embedded","profile":{"schemaVersion":1,"memory":{"mode":"static_hybrid","autoStaticThreshold":16,"pathCaps":{}},"optimization":{"simdAutoUnroll":true,"hotEnabled":false,"hotTypes":[],"hotDepth":4}}}"#;
        let save_req = format!(
            "POST /api/save_profile HTTP/1.1\r\nHost: 127.0.0.1:1421\r\nContent-Length: {}\r\n\r\n{}",
            save_body.len(),
            save_body
        );
        let save_resp = run_raw_http(save_req.as_bytes(), &ctx);
        assert!(save_resp.starts_with("HTTP/1.1 200 OK"), "{save_resp}");
        assert!(save_resp.contains("\"id\":\"mcu-static\""), "{save_resp}");
        assert!(save_resp.contains("\"mode\":\"static_hybrid\""), "{save_resp}");
        assert!(save_resp.contains("\"autoStaticThreshold\":16"), "{save_resp}");

        // Legacy static_cap + staticCap payload must deserialize cleanly into static_hybrid + autoStaticThreshold
        let legacy_body = r#"{"name":"Legacy Static","description":"Compat","profile":{"schemaVersion":1,"memory":{"mode":"static_cap","staticCap":24,"pathCaps":{}},"optimization":{"simdAutoUnroll":true,"hotEnabled":false,"hotTypes":[],"hotDepth":4}}}"#;
        let legacy_req = format!(
            "POST /api/save_profile HTTP/1.1\r\nHost: 127.0.0.1:1421\r\nContent-Length: {}\r\n\r\n{}",
            legacy_body.len(),
            legacy_body
        );
        let legacy_resp = run_raw_http(legacy_req.as_bytes(), &ctx);
        assert!(legacy_resp.starts_with("HTTP/1.1 200 OK"), "{legacy_resp}");
        assert!(legacy_resp.contains("\"mode\":\"static_hybrid\""), "{legacy_resp}");
        assert!(legacy_resp.contains("\"autoStaticThreshold\":24"), "{legacy_resp}");

        let del_body = r#"{"id":"mcu-static"}"#;
        let del_req = format!(
            "POST /api/delete_profile HTTP/1.1\r\nHost: 127.0.0.1:1421\r\nContent-Length: {}\r\n\r\n{}",
            del_body.len(),
            del_body
        );
        let del_resp = run_raw_http(del_req.as_bytes(), &ctx);
        assert!(del_resp.starts_with("HTTP/1.1 200 OK"), "{del_resp}");
        assert!(del_resp.contains("\"deleted\":true"), "{del_resp}");

        let _ = fs::remove_dir_all(&user_dir);
    }
}
