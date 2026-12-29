//! One connection to Momo: JSON objects, one per line, over a Unix socket or a Windows named pipe.

use std::io;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::runtime::Runtime;

use serde_json::{Map, Value, json};

use crate::json::{Unread, read, utf16_units};
use crate::protocol::MAX_FRAME_BYTES;

pub type Frame = Map<String, Value>;

pub struct Conn {
    io: Transport,
    runtime: Runtime,
}

struct Transport {
    reader: Box<dyn AsyncRead + Unpin + Send>,
    writer: Box<dyn AsyncWrite + Unpin + Send>,
    buf: Vec<u8>,
    scanned: usize,
    units: usize,
    next: u64,
    closed: bool,
}

/// The response a request gets when the connection ends before its answer.
pub fn gone(id: u64) -> Frame {
    // `disconnected`: the connection dropped mid-request, which says nothing of whether the request ran (no exit, no
    // timeout).
    match json!({ "id": id, "ok": false, "error": { "code": "unavailable", "reason": "disconnected", "message": "Momo closed the connection" } })
    {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

#[cfg(unix)]
pub async fn connect(path: &str) -> io::Result<impl AsyncRead + AsyncWrite + Unpin + 'static> {
    tokio::net::UnixStream::connect(path).await
}

#[cfg(windows)]
pub async fn connect(path: &str) -> io::Result<impl AsyncRead + AsyncWrite + Unpin + 'static> {
    use std::time::Instant;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(path) {
            Err(e) if e.raw_os_error() == Some(231) && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
            result => return result,
        }
    }
}

// Keep long-running actions, server-owned waits and event streams on their own lifetimes.
// The deadline covers the entire query, including writes and incomplete or unrelated frames.
pub fn response_limit(frame: &Frame) -> Option<Duration> {
    let method = frame.get("method")?.as_str()?;
    let action = frame.get("args").and_then(|args| args["action"].as_str());
    let tool = frame.get("tool").and_then(Value::as_str);
    let seconds = match method {
        "hello" => 10,
        "hostTools" | "state" | "request" => 60,
        "tool" => match (tool, action) {
            (Some("momo_sessions" | "momo_app_list"), _)
            | (Some("momo_bot"), Some("list" | "workers"))
            | (Some("momo_item"), Some("list"))
            | (
                Some("momo_app"),
                Some("sidebar.projects" | "remote.devices" | "extensions.mcp_servers"),
            ) => 60,
            _ => return None,
        },
        _ => return None,
    };
    Some(Duration::from_secs(seconds))
}

pub fn unanswered(limit: Duration) -> String {
    format!(
        "Momo did not answer within {} seconds. The request was not resent.",
        limit.as_secs()
    )
}

impl Conn {
    pub fn open(path: &str) -> io::Result<Conn> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let stream = runtime.block_on(connect(path))?;
        let (reader, writer) = tokio::io::split(stream);
        Ok(Conn {
            runtime,
            io: Transport::new(Box::new(reader), Box::new(writer)),
        })
    }

    pub fn send(&mut self, body: Frame) -> Option<u64> {
        self.runtime.block_on(self.io.send(body))
    }

    pub fn next_frame(&mut self) -> Option<Frame> {
        self.runtime.block_on(self.io.next_frame())
    }

    pub fn request(&mut self, body: Frame) -> Frame {
        self.runtime.block_on(self.io.request(body))
    }
}

impl Transport {
    fn new(
        reader: Box<dyn AsyncRead + Unpin + Send>,
        writer: Box<dyn AsyncWrite + Unpin + Send>,
    ) -> Self {
        Self {
            reader,
            writer,
            buf: Vec::new(),
            scanned: 0,
            units: 0,
            next: 1,
            closed: false,
        }
    }

    /// Writes `body` with the next id; `None` when the connection is closed.
    async fn send(&mut self, mut body: Frame) -> Option<u64> {
        if self.closed {
            return None;
        }
        let id = self.next;
        self.next += 1;
        body.insert("id".into(), id.into());
        let mut line = serde_json::to_vec(&body).unwrap_or_default();
        line.push(b'\n');
        if self.writer.write_all(&line).await.is_err() {
            self.closed = true;
            return None;
        }
        Some(id)
    }

    /// Sends `body` and waits for the response carrying its id, skipping everything else.
    async fn request(&mut self, body: Frame) -> Frame {
        let Some(limit) = response_limit(&body) else {
            return self.exchange(body).await;
        };
        let id = self.next;
        match tokio::time::timeout(limit, self.exchange(body)).await {
            Ok(reply) => reply,
            Err(_) => {
                self.closed = true;
                let mut frame = gone(id);
                frame["error"] = json!({"code":"app_not_responding", "message":unanswered(limit)});
                frame
            }
        }
    }

    async fn exchange(&mut self, body: Frame) -> Frame {
        let Some(id) = self.send(body).await else {
            return gone(0);
        };
        while let Some(frame) = self.next_frame().await {
            if !frame.contains_key("sub") && is_response_to(&frame, id) {
                return frame;
            }
        }
        gone(id)
    }

    /// The next line that is a JSON object; `None` once the stream ended, a line outgrew `MAX_FRAME_BYTES`
    /// (counted in UTF-16 units, as the TypeScript CLI counted its decoded buffer) or a line nests deeper than
    /// this reader goes (it may be the answer waited for, so the wait ends instead of running on).
    async fn next_frame(&mut self) -> Option<Frame> {
        loop {
            // `buf[..scanned]` is known to hold no newline and to be `units` UTF-16 units long.
            if let Some(found) = self.buf[self.scanned..].iter().position(|b| *b == b'\n') {
                let at = self.scanned + found;
                let line: Vec<u8> = self.buf.drain(..=at).collect();
                (self.scanned, self.units) = (0, 0);
                match read(&line[..at]) {
                    Ok(Value::Object(frame)) => return Some(frame),
                    Err(Unread::TooDeep) => {
                        self.closed = true;
                        return None;
                    }
                    _ => continue,
                }
            }
            self.units += utf16_units(&self.buf[self.scanned..]);
            self.scanned = self.buf.len();
            if self.closed || self.units > MAX_FRAME_BYTES {
                self.closed = true;
                return None;
            }
            let mut chunk = [0u8; 64 * 1024];
            match self.reader.read(&mut chunk).await {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Ok(0) | Err(_) => {
                    self.closed = true;
                    return None;
                }
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
            }
        }
    }
}

pub fn is_response_to(frame: &Frame, id: u64) -> bool {
    frame.contains_key("ok") && frame.get("id").and_then(Value::as_f64) == Some(id as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_partial_reply_does_not_extend_a_list_query_or_resend_it() {
        let (mut host, socket) = tokio::io::duplex(1024);
        host.write_all(b"{").await.unwrap();
        let (reader, writer) = tokio::io::split(socket);
        let mut conn = Transport::new(Box::new(reader), Box::new(writer));
        let request = json!({"method":"tool","tool":"momo_bot","args":{"action":"list"}});
        let reply = conn.request(request.as_object().unwrap().clone()).await;
        assert_eq!(reply["error"]["code"], "app_not_responding");
        assert!(conn.closed);
        drop(conn);
        let mut sent = String::new();
        host.read_to_string(&mut sent).await.unwrap();
        assert_eq!(sent.lines().count(), 1);
        for request in [
            json!({"method":"wait"}),
            json!({"method":"tool","tool":"momo_session_open"}),
        ] {
            assert_eq!(response_limit(request.as_object().unwrap()), None);
        }
    }

    fn answered(lines: Vec<u8>) -> Frame {
        let mut conn = Transport::new(
            Box::new(io::Cursor::new(lines)),
            Box::new(tokio::io::sink()),
        );
        let mut body = Map::new();
        body.insert("method".into(), "state".into());
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(conn.request(body))
    }

    #[test]
    fn a_title_cut_through_an_emoji_still_answers() {
        // Momo cuts titles by UTF-16 unit; half an emoji arrives as a lone escape serde_json alone refuses.
        let line = br#"{"id":1,"ok":true,"result":{"title":"t\ud83d"}}"#.to_vec();
        let frame = answered([line, b"\n".to_vec()].concat());
        assert_eq!(frame["result"]["title"], "t\u{fffd}");
    }

    #[test]
    fn skips_what_is_not_its_answer() {
        let lines = b"\nnot json\n[1]\n{\"id\":7,\"ok\":true}\n{\"sub\":1,\"ok\":true,\"id\":1}\n{\"id\":1,\"ok\":true,\"result\":2}\n";
        assert_eq!(answered(lines.to_vec())["result"], 2);
    }

    #[test]
    fn the_end_of_the_stream_answers_unavailable() {
        let frame = answered(b"{\"id\":1,\"ok\":tr".to_vec());
        assert_eq!(frame["error"]["code"], "unavailable");
    }

    #[test]
    fn an_answer_nested_deeper_than_it_reads_ends_the_wait() {
        let deep = format!(
            "{{\"id\":1,\"ok\":true,\"result\":{}{}}}\n",
            "[".repeat(200),
            "]".repeat(200)
        );
        let frame = answered([deep.as_bytes(), b"{\"id\":1,\"ok\":true,\"result\":2}\n"].concat());
        assert_eq!(frame["error"]["code"], "unavailable");
    }

    #[test]
    fn the_frame_limit_counts_characters_not_bytes() {
        // Just under the limit in UTF-16 units, three times that in bytes.
        let text = "가".repeat(MAX_FRAME_BYTES - 64);
        let line = format!("{{\"id\":1,\"ok\":true,\"result\":\"{text}\"}}\n");
        assert_eq!(answered(line.into_bytes())["result"], text.as_str());
        let long = format!(
            "{{\"id\":1,\"ok\":true,\"result\":\"{}\"}}\n",
            "a".repeat(MAX_FRAME_BYTES + 128 * 1024)
        );
        assert_eq!(answered(long.into_bytes())["error"]["code"], "unavailable");
    }
}
