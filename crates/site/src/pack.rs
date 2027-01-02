//! Compression for pages, assets and live streams, using zstd (already in the binary and supported by
//! Chrome 123+, Firefox 126+, Safari 26.3+ and Node 24+).

use axum::body::{Body, Bytes, HttpBody, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::sync::Mutex;
use zstd::bulk::Compressor;
use zstd::stream::raw::{Encoder, InBuffer, Operation, OutBuffer};
use zstd::zstd_safe::{CParameter, Strategy};

/// Below this size compression overhead is not worth it.
const SMALL: usize = 256;
/// Safety limit when buffering a one-shot response for compression. Larger bodies pass through untouched.
const MOST: usize = 16 << 20;
/// Fast zstd level for one-shot pages and assets.
const LEVEL: i32 = 3;
/// Cap on idle zstd contexts kept in the pool across worker threads.
const POOL_MAX: usize = 16;
/// Don't keep a context that grew for a multi-megabyte body parked in the pool.
const POOL_BODY_MAX: usize = 1 << 20;

static POOL: Mutex<Vec<Compressor<'static>>> = Mutex::new(Vec::new());

fn compress_zstd(raw: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut compressor = match POOL.lock().unwrap_or_else(|e| e.into_inner()).pop() {
        Some(c) => c,
        None => Compressor::new(LEVEL)?,
    };
    let packed = compressor.compress(raw);
    if packed.is_ok() && raw.len() <= POOL_BODY_MAX {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        if pool.len() < POOL_MAX {
            pool.push(compressor);
        }
    }
    packed
}

/// Whether the client accepts `zstd` (respecting `;q=0`).
pub fn accepts_zstd(headers: &HeaderMap) -> bool {
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(text) = value.to_str() else { continue };
        for item in text.split(',') {
            let mut parts = item.split(';');
            let Some(name) = parts.next().map(str::trim) else { continue };
            if !name.eq_ignore_ascii_case("zstd") {
                continue;
            }
            let refused = parts.any(|p| {
                p.trim()
                    .strip_prefix("q=")
                    .or_else(|| p.trim().strip_prefix("Q="))
                    .and_then(|q| q.trim().parse::<f32>().ok())
                    .is_some_and(|q| q <= 0.0)
            });
            return !refused;
        }
    }
    false
}

/// Ensures `Vary` includes `accept-encoding` without discarding existing entries such as `sec-fetch-dest` or `accept`.
pub fn add_vary(headers: &mut HeaderMap) {
    let has = headers.get_all(header::VARY).iter().filter_map(|v| v.to_str().ok()).any(|v| v.split(',').any(|tok| tok.trim().eq_ignore_ascii_case("accept-encoding")));
    if !has {
        headers.append(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
}

fn is_compressible(headers: &HeaderMap) -> bool {
    if headers.contains_key(header::CONTENT_ENCODING) {
        return false;
    }
    let Some(kind) = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) else { return false };
    let mime = kind.split(';').next().unwrap_or("").trim();
    if mime.eq_ignore_ascii_case("text/event-stream") {
        return false;
    }
    mime.starts_with("text/") || mime.eq_ignore_ascii_case("application/javascript") || mime.eq_ignore_ascii_case("application/json") || mime.eq_ignore_ascii_case("image/svg+xml")
}

/// Axum middleware that compresses text/HTML/CSS/JS/SVG/JSON responses when the client accepts zstd.
pub async fn compress(request: Request, next: Next) -> Response {
    let wants = accepts_zstd(request.headers());
    let is_head = request.method() == Method::HEAD;
    let mut response = next.run(request).await;
    if !is_compressible(response.headers()) {
        return response;
    }
    add_vary(response.headers_mut());
    if !wants || is_head {
        return response;
    }
    // Check the exact body size before consuming it so bodies over MOST (or unknown-length streams)
    // pass straight through untouched instead of turning into an empty response.
    let Some(size) = response.body().size_hint().exact().and_then(|n| usize::try_from(n).ok()) else {
        return response;
    };
    if !(SMALL..=MOST).contains(&size) {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(raw) = to_bytes(body, MOST).await else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    match compress_zstd(&raw) {
        Ok(packed) if packed.len() < raw.len() => {
            parts.headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("zstd"));
            parts.headers.insert(header::CONTENT_LENGTH, HeaderValue::from(packed.len()));
            Response::from_parts(parts, Body::from(packed))
        }
        _ => Response::from_parts(parts, Body::from(raw)),
    }
}

/// Streaming zstd encoder for SSE: flushes after every event so browsers get updates at once while
/// keeping a 256 KB sliding window (2^18) and small hash table across the whole connection.
pub struct ZstdStream {
    encoder: Encoder<'static>,
}

impl ZstdStream {
    pub fn new() -> std::io::Result<ZstdStream> {
        let mut encoder = Encoder::new(1)?;
        encoder.set_parameter(CParameter::WindowLog(18))?;
        encoder.set_parameter(CParameter::HashLog(14))?;
        encoder.set_parameter(CParameter::Strategy(Strategy::ZSTD_fast))?;
        Ok(ZstdStream { encoder })
    }

    pub fn push(&mut self, chunk: &[u8]) -> std::io::Result<Bytes> {
        let mut out = Vec::new();
        let mut input = InBuffer::around(chunk);
        while input.pos() < chunk.len() {
            out.reserve(4096);
            let pos = out.len();
            let mut buf = OutBuffer::around_pos(&mut out, pos);
            self.encoder.run(&mut input, &mut buf)?;
        }
        loop {
            out.reserve(4096);
            let pos = out.len();
            let mut buf = OutBuffer::around_pos(&mut out, pos);
            if self.encoder.flush(&mut buf)? == 0 {
                break;
            }
        }
        Ok(Bytes::from(out))
    }
}
