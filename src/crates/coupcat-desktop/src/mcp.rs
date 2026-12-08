// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! A small MCP server (#67), so that an agent can edit the open project.
//!
//! It speaks MCP's "streamable HTTP" with plain JSON answers, on this computer
//! only: it listens on 127.0.0.1, wants the key in `Authorization`, and turns
//! away requests that a web page could send (an `Origin`, or another `Host`).
//! The server thread never touches the project: each tool call is handed to the
//! interface through a channel, and waits for its answer.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

pub const PORT: u16 = 47800;
const MAX_BODY: usize = 1 << 20;
const MAX_HEADERS: u64 = 16 * 1024;
const MAX_CONNECTIONS: usize = 8;
const ANSWER_WAIT: Duration = Duration::from_secs(60);
const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// One tool call waiting for the interface.
pub struct Call {
    pub name: String,
    pub args: Value,
    /// The tool's result, or why it could not be done.
    pub reply: Sender<Result<Value, String>>,
}

/// A running server. Dropping it stops it.
pub struct Server {
    pub port: u16,
    stop: Arc<AtomicBool>,
    listening: Option<thread::JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so that it sees the flag.
        let woken = TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)));
        // Wait for the port to be free, so that it can be opened again at once.
        if let (Ok(_), Some(listening)) = (woken, self.listening.take()) {
            let _ = listening.join();
        }
    }
}

/// Listen on `port` (0 picks one). Tool calls arrive on the receiver.
pub fn start(port: u16, key: String) -> std::io::Result<(Server, Receiver<Call>)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let port = listener.local_addr()?.port();
    let stop = Arc::new(AtomicBool::new(false));
    let (calls, inbox) = channel();
    let flag = stop.clone();
    let key = Arc::new(key);
    let open = Arc::new(AtomicUsize::new(0));
    let listening = thread::spawn(move || {
        for stream in listener.incoming() {
            if flag.load(Ordering::SeqCst) {
                break;
            }
            let Ok(stream) = stream else { continue };
            if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                open.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let (key, calls, open, flag) = (key.clone(), calls.clone(), open.clone(), flag.clone());
            thread::spawn(move || {
                serve(stream, port, &key, &calls, &flag);
                open.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    let server = Server {
        port,
        stop,
        listening: Some(listening),
    };
    Ok((server, inbox))
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    length: usize,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

fn read_head(reader: &mut impl BufRead) -> Option<Request> {
    let mut head = reader.take(MAX_HEADERS);
    let mut line = String::new();
    head.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next()?.to_string(), parts.next()?.to_string());
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if head.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    let mut request = Request {
        method,
        path,
        headers,
        length: 0,
    };
    request.length = match request.header("content-length") {
        Some(v) => v.parse().ok()?,
        None => 0,
    };
    Some(request)
}

/// Why the request is refused before its body is read, if it is.
fn refusal(request: &Request, port: u16, key: &str) -> Option<&'static str> {
    // A browser always names the page it comes from; agents do not.
    if request.header("origin").is_some() {
        return Some("403 Forbidden");
    }
    let host = request.header("host").unwrap_or_default();
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return Some("403 Forbidden");
    }
    let given = request
        .header("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    // Compared whole, so that the time taken says nothing about the key.
    let same = given.len() == key.len()
        && given
            .bytes()
            .zip(key.bytes())
            .fold(0u8, |d, (a, b)| d | (a ^ b))
            == 0;
    if key.is_empty() || !same {
        return Some("401 Unauthorized");
    }
    if request.path != "/mcp" {
        return Some("404 Not Found");
    }
    if request.method != "POST" {
        return Some("405 Method Not Allowed");
    }
    if request.length > MAX_BODY {
        return Some("413 Payload Too Large");
    }
    None
}

fn serve(stream: TcpStream, port: u16, key: &str, calls: &Sender<Call>, stop: &AtomicBool) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(&stream);
    let Some(request) = read_head(&mut reader) else {
        return;
    };
    if let Some(status) = refusal(&request, port, key) {
        respond(&stream, status, None);
        return;
    }
    let mut body = vec![0; request.length];
    if reader.read_exact(&mut body).is_err() || stop.load(Ordering::SeqCst) {
        return;
    }
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        let error = failure(Value::Null, -32700, "Parse error");
        respond(&stream, "400 Bad Request", Some(&error));
        return;
    };
    match answer(&message, calls) {
        Some(reply) => respond(&stream, "200 OK", Some(&reply)),
        // A notification wants no answer.
        None => respond(&stream, "202 Accepted", None),
    }
}

fn respond(mut stream: &TcpStream, status: &str, body: Option<&Value>) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn failure(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// A tool's result as MCP content: a picture under `_jpeg` (base64) is sent as
/// an image, and the rest as text.
fn content(mut value: Value) -> Value {
    let picture = value.as_object_mut().and_then(|o| o.remove("_jpeg"));
    let words = json!({ "type": "text", "text": value.to_string() });
    match picture {
        Some(data) => json!([{ "type": "image", "mimeType": "image/jpeg", "data": data }, words]),
        None => json!([words]),
    }
}

/// Answer one JSON-RPC message. None for notifications and responses.
fn answer(message: &Value, calls: &Sender<Call>) -> Option<Value> {
    let Some(object) = message.as_object() else {
        return Some(failure(Value::Null, -32600, "Invalid Request"));
    };
    let id = object.get("id")?.clone();
    let method = object.get("method")?.as_str()?;
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let version = PROTOCOLS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&PROTOCOLS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "coupcat", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "Edits the video project open in CoupCat. Call get_project first. Times are in seconds; track 1 is the background and higher numbers are drawn on top. Every edit can be reverted with undo. To find the moments of a long recording by what happens in it: transcribe it and read every page, use search_transcript for key words, find_highlights for loud reactions (it brings what was said around each) and get_frame to check. A good moment has both narrative sense and emotion: start where the situation is set up and end after the reaction. Send them with propose_moments so the user chooses in CoupCat; use keep_ranges only if the user asks you to cut. Never make video files with other tools.",
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": crate::mcp_tools::list() }),
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return Some(failure(id, -32602, "Missing tool name"));
            };
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (reply, wait) = channel();
            let sent = calls.send(Call {
                name: name.to_string(),
                args,
                reply,
            });
            let outcome = match sent {
                Ok(()) => wait
                    .recv_timeout(ANSWER_WAIT)
                    .unwrap_or_else(|_| Err("CoupCat no respondió.".to_string())),
                Err(_) => Err("El modo agente está apagado.".to_string()),
            };
            match outcome {
                Ok(value) => json!({ "content": content(value), "isError": false }),
                Err(why) => json!({ "content": [{ "type": "text", "text": why }], "isError": true }),
            }
        }
        _ => return Some(failure(id, -32601, "Method not found")),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(port: u16, headers: &str, body: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let request = format!(
            "POST /mcp HTTP/1.1\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply);
        reply
    }

    #[test]
    fn only_the_key_from_this_computer_gets_in() {
        let (server, calls) = start(0, "secreto".to_string()).unwrap();
        let port = server.port;
        let host = format!("Host: 127.0.0.1:{port}\r\n");
        let good = format!("{host}Authorization: Bearer secreto\r\n");
        let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        assert!(post(port, &good, ping).starts_with("HTTP/1.1 200"));
        assert!(post(port, &host, ping).starts_with("HTTP/1.1 401"));
        let wrong = format!("{host}Authorization: Bearer secretx\r\n");
        assert!(post(port, &wrong, ping).starts_with("HTTP/1.1 401"));
        let page = format!("{good}Origin: https://example.com\r\n");
        assert!(post(port, &page, ping).starts_with("HTTP/1.1 403"));
        let rebound = "Host: example.com\r\nAuthorization: Bearer secreto\r\n";
        assert!(post(port, rebound, ping).starts_with("HTTP/1.1 403"));
        let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        assert!(post(port, &good, note).starts_with("HTTP/1.1 202"));

        // A tool call waits for whoever holds the receiver.
        let ui = thread::spawn(move || {
            let call = calls.recv().unwrap();
            assert_eq!(call.name, "undo");
            call.reply.send(Err("nada que deshacer".to_string())).unwrap();
        });
        let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"undo"}}"#;
        let reply = post(port, &good, call);
        assert!(reply.contains("nada que deshacer") && reply.contains(r#""isError":true"#));
        ui.join().unwrap();
        let shown = content(json!({ "_jpeg": "AAAA", "time": 1 }));
        assert_eq!(shown[0]["type"], "image");
        assert_eq!(shown[1]["text"], r#"{"time":1}"#);
        drop(server);
    }
}
