//! 작은 HTTP/1.1. 연결 하나에 부탁 하나를 받고 닫음. 길이를 적은 `POST`만 받아, 앞의 프록시와
//! 부탁의 끝을 다르게 읽을 일이 없음

use crate::Failure;
use askt_proto::relay::{MAX_BODY, Refusal, Refused};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const MAX_HEAD: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_CONNECTIONS: usize = 128;
/// 부탁을 다 받기까지의 시간
const READ_TIME: Duration = Duration::from_secs(10);
const WRITE_TIME: Duration = Duration::from_secs(10);
/// 거절한 뒤 나머지를 버리며 기다리는 시간. 바로 닫으면 상대가 까닭을 읽지 못함
const DRAIN_TIME: Duration = Duration::from_secs(2);

/// 처리기는 경로, `Authorization` 값, 본문을 받아 상태와 JSON을 냄
pub fn serve(
    listener: TcpListener,
    paths: &[&'static str],
    handler: impl Fn(&str, Option<&str>, &[u8]) -> (u16, Vec<u8>) + Send + Sync + 'static,
) -> Result<(), Failure> {
    let handler = Arc::new(handler);
    let paths: Arc<[&'static str]> = paths.into();
    let open = Arc::new(AtomicUsize::new(0));
    loop {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) => {
                // 파일 수의 상한 같은 잠깐의 실패. 쉬지 않으면 CPU를 다 씀
                crate::log(&format!("연결을 받지 못함: {e}"));
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let guard = Guard(Arc::clone(&open));
        let (handler, paths) = (Arc::clone(&handler), Arc::clone(&paths));
        let spawned = std::thread::Builder::new().spawn(move || {
            let _guard = guard;
            // 상대가 끊은 것뿐이라 남길 것이 없음
            let _ = exchange(stream, &paths, &*handler);
        });
        if let Err(e) = spawned {
            crate::log(&format!("연결을 처리하지 못함: {e}"));
        }
    }
}

struct Guard(Arc<AtomicUsize>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Request {
    path: &'static str,
    auth: Option<String>,
    body: Vec<u8>,
}

fn exchange(
    mut stream: TcpStream,
    paths: &[&'static str],
    handler: &impl Fn(&str, Option<&str>, &[u8]) -> (u16, Vec<u8>),
) -> std::io::Result<()> {
    stream.set_write_timeout(Some(WRITE_TIME))?;
    let mut input = Timed {
        stream: stream.try_clone()?,
        until: Instant::now() + READ_TIME,
    };
    let request = match read(&mut input, paths)? {
        Ok(request) => request,
        Err((status, why)) => {
            let error = match status {
                413 => Refusal::TooLarge,
                _ => Refusal::Invalid,
            };
            let message = why.to_owned();
            reply(
                &mut stream,
                status,
                &crate::json(&Refused { error, message }),
            )?;
            stream.shutdown(Shutdown::Write)?;
            input.until = Instant::now() + DRAIN_TIME;
            std::io::copy(&mut input.take(2 * MAX_BODY as u64), &mut std::io::sink())?;
            return Ok(());
        }
    };
    let (status, body) = handler(request.path, request.auth.as_deref(), &request.body);
    reply(&mut stream, status, &body)
}

/// 읽을 때마다 남은 시간만 기다림. 한 글자씩 천천히 보내도 합이 넘지 않음
struct Timed {
    stream: TcpStream,
    until: Instant,
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

type Refusing = (u16, &'static str);

/// 바깥의 `Err`는 연결이 끊긴 것, 안의 `Err`는 거절
fn read(input: &mut Timed, paths: &[&'static str]) -> std::io::Result<Result<Request, Refusing>> {
    let mut bytes = Vec::new();
    let mut piece = [0; 8 * 1024];
    let (head, mut request, length) = loop {
        match parse(&bytes, paths) {
            Ok(Some(parsed)) => break parsed,
            Ok(None) if bytes.len() >= MAX_HEAD => return Ok(Err((431, "머리말이 너무 김"))),
            Ok(None) => {}
            Err(refusing) => return Ok(Err(refusing)),
        }
        let n = input.read(&mut piece)?;
        if n == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        bytes.extend_from_slice(&piece[..n]);
    };
    let mut body = bytes.split_off(head);
    if body.len() > length {
        return Ok(Err((400, "본문이 적은 길이보다 김")));
    }
    let left = (length - body.len()) as u64;
    if input.take(left).read_to_end(&mut body)? as u64 != left {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    request.body = body;
    Ok(Ok(request))
}

/// 머리말이 다 왔으면 머리말의 길이, 부탁, 본문의 길이
fn parse(
    bytes: &[u8],
    paths: &[&'static str],
) -> Result<Option<(usize, Request, usize)>, Refusing> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut headers);
    let head = match parsed.parse(bytes) {
        Ok(httparse::Status::Complete(n)) => n,
        Ok(httparse::Status::Partial) => return Ok(None),
        Err(_) => return Err((400, "HTTP가 아님")),
    };
    if parsed.method != Some("POST") {
        return Err((405, "POST만 받음"));
    }
    let path = paths
        .iter()
        .find(|p| Some(**p) == parsed.path)
        .ok_or((404, "없는 경로"))?;
    let all = |name: &str| {
        let found = parsed
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case(name));
        found.map(|h| h.value).collect::<Vec<_>>()
    };
    if !all("transfer-encoding").is_empty() {
        return Err((400, "Transfer-Encoding은 받지 않음"));
    }
    let length = match all("content-length")[..] {
        [] => return Err((411, "Content-Length가 필요함")),
        // `parse`는 `+2`도 받음
        [v] if !v.is_empty() && v.iter().all(u8::is_ascii_digit) => std::str::from_utf8(v)
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or((413, "본문이 너무 김"))?,
        _ => return Err((400, "Content-Length가 잘못됨")),
    };
    if length > MAX_BODY {
        return Err((413, "본문이 너무 김"));
    }
    let auth = match all("authorization")[..] {
        [] => None,
        [v] => Some(String::from_utf8_lossy(v).into_owned()),
        _ => return Err((400, "Authorization이 여러 개임")),
    };
    let request = Request {
        path,
        auth,
        body: Vec::new(),
    };
    Ok(Some((head, request, length)))
}

fn reply(stream: &mut TcpStream, status: u16, body: &[u8]) -> std::io::Result<()> {
    let reason = if status == 200 { "OK" } else { "Refused" };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(&[head.as_bytes(), body].concat())
}
