//! 중계 서버에 하는 부탁. 내 컴퓨터가 아닌 곳에는 TLS로만 말함

use askt_proto::relay::{Refusal, Refused};
use askt_seal::{Keys, sign_request};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::net::IpAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ureq::Agent;
use ureq::http::Uri;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const TIME: Duration = Duration::from_secs(10);
const MAX_REPLY: u64 = 4 * 1024 * 1024;

pub(super) enum Trouble {
    /// 서버가 답하지 않음. 부탁이 닿았는지는 모름
    Offline(String),
    Refused(Refused),
}

pub(super) struct Link {
    server: String,
    agent: Agent,
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `https://<서버>`이거나 내 컴퓨터의 `http://`. 경로, 물음표 뒤, 사용자 이름은 받지 않음
pub(super) fn address(text: &str) -> Result<String, &'static str> {
    const SHAPE: &str = "주소는 https://ask.example.com 같은 모양이어야 함";
    let uri: Uri = text.parse().map_err(|_| SHAPE)?;
    let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
        return Err(SHAPE);
    };
    if authority.as_str().contains('@') || !matches!(uri.path(), "" | "/") || uri.query().is_some()
    {
        return Err(SHAPE);
    }
    match scheme {
        "https" => {}
        "http" if is_mine(authority.host()) => {}
        "http" => {
            return Err("내 컴퓨터가 아닌 서버에는 https://로만 붙음");
        }
        _ => return Err(SHAPE),
    }
    Ok(format!("{scheme}://{authority}"))
}

fn is_mine(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost" || bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn agent(server: &str, roots: RootCerts) -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(roots)
        .build();
    let mut config = Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(TIME))
        .http_status_as_error(false)
        // 서버가 가리키는 아무 곳에나 말을 걸지 않음
        .max_redirects(0)
        .max_redirects_will_error(false);
    if server.starts_with("http://") {
        // 내 컴퓨터의 서버에 하는 말이 바깥 프록시로 나가지 않게 함
        config = config.proxy(None);
    }
    config.build().new_agent()
}

impl Link {
    pub(super) fn new(server: String) -> Self {
        Self {
            agent: agent(&server, RootCerts::PlatformVerifier),
            server,
        }
    }

    pub(super) fn call<T: DeserializeOwned>(
        &self,
        keys: &Keys,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, Trouble> {
        let offline = |e: &dyn std::fmt::Display| Trouble::Offline(e.to_string());
        let body = serde_json::to_vec(body).map_err(|e| offline(&e))?;
        let auth = sign_request(keys, path, &body, now()).map_err(|e| offline(&e))?;
        let mut reply = self
            .agent
            .post(format!("{}{path}", self.server))
            .header("Authorization", auth)
            .header("Content-Type", "application/json")
            .send(&body[..])
            .map_err(|e| offline(&e))?;
        let status = reply.status();
        let bytes = reply
            .body_mut()
            .with_config()
            .limit(MAX_REPLY)
            .read_to_vec()
            .map_err(|e| offline(&e))?;
        if status == 200 {
            return serde_json::from_slice(&bytes)
                .map_err(|_| offline(&"askt-server가 아닌 것이 답함"));
        }
        // 앞의 프록시가 낸 502 같은 것은 서버의 거절이 아님
        match serde_json::from_slice::<Refused>(&bytes) {
            Ok(refused) if !matches!(refused.error, Refusal::Broken) => {
                Err(Trouble::Refused(refused))
            }
            Ok(refused) => Err(Trouble::Offline(refused.message)),
            Err(_) => Err(offline(&format!("서버의 상태가 {}임", status.as_u16()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::process::{Child, Command, Stdio};
    use ureq::tls::Certificate;

    #[test]
    fn plain_http_is_only_for_this_computer() {
        for good in [
            "https://ask.example.com",
            "https://ask.example.com:8443/",
            "http://127.0.0.1:8123",
            "http://127.8.8.8",
            "http://[::1]:8123",
            "http://localhost:8123",
        ] {
            let kept = address(good).expect(good);
            assert_eq!(kept, good.trim_end_matches('/'));
        }
        for bad in [
            "http://ask.example.com",
            "http://10.0.0.5:8123",
            "http://0.0.0.0:8123",
            "http://localhost.example.com",
            "http://127.0.0.1.example.com",
            "http://127.0.0.1@example.com",
            "https://me:pw@example.com",
            "https://ask.example.com/relay",
            "https://ask.example.com?x=1",
            "ftp://127.0.0.1",
            "ask.example.com",
            "",
        ] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    struct Tls {
        dir: tempfile::TempDir,
        child: Child,
        port: u16,
    }

    impl Drop for Tls {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// 스스로 서명한 인증서의 서버. 무엇을 보내든 `{"error": ...}`로 거절함
    fn tls_server() -> Tls {
        let dir = tempfile::tempdir().unwrap();
        let config = "[req]\ndistinguished_name=d\nx509_extensions=e\nprompt=no\n[d]\nCN=localhost\n\
             [e]\nsubjectAltName=DNS:localhost\nbasicConstraints=critical,CA:TRUE\n\
             extendedKeyUsage=serverAuth\n";
        std::fs::write(dir.path().join("c"), config).unwrap();
        let made = Command::new("openssl")
            .current_dir(dir.path())
            .args([
                "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "30",
            ])
            .args(["-config", "c", "-keyout", "key", "-out", "cert"])
            .output()
            .unwrap();
        assert!(made.status.success());
        // 빈 포트를 골라 바로 놓고 openssl에 줌
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap()
            .port();
        let mut child = Command::new("openssl")
            .current_dir(dir.path())
            .args(["s_server", "-cert", "cert", "-key", "key", "-accept"])
            .arg(port.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let body = r#"{"error":"limit","message":"가짜"}"#;
        let reply = format!(
            "HTTP/1.1 429 x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        while !line.starts_with("ACCEPT") {
            line.clear();
            assert_ne!(out.read_line(&mut line).unwrap(), 0);
        }
        let mut input = child.stdin.take().unwrap();
        std::thread::spawn(move || {
            // 부탁이 오면 답함. 악수가 깨지면 부탁이 없어 답하지 않음
            for line in out.lines().map_while(Result::ok) {
                if line.starts_with("POST ") {
                    let _ = input.write_all(reply.as_bytes());
                    let _ = input.flush();
                }
            }
        });
        Tls { dir, child, port }
    }

    fn call(tls: &Tls, roots: RootCerts) -> Trouble {
        let server = format!("https://localhost:{}", tls.port);
        let link = Link {
            agent: agent(&server, roots),
            server,
        };
        let keys = Keys::generate().unwrap();
        link.call::<()>(&keys, "/v1/people", &()).unwrap_err()
    }

    #[test]
    fn a_server_with_an_unknown_certificate_gets_nothing() {
        let tls = tls_server();
        match call(&tls, RootCerts::PlatformVerifier) {
            Trouble::Offline(_) => {}
            Trouble::Refused(r) => panic!("모르는 인증서의 서버가 답함: {}", r.message),
        }
    }

    /// 인증서를 믿으면 같은 길로 말이 통함. 위의 거절이 다른 까닭이 아님을 보임
    #[test]
    fn a_server_with_a_trusted_certificate_answers() {
        let tls = tls_server();
        let pem = std::fs::read(tls.dir.path().join("cert")).unwrap();
        let root = Certificate::from_pem(&pem).unwrap();
        match call(&tls, RootCerts::new_with_certs(&[root])) {
            Trouble::Refused(r) => assert_eq!(r.error, Refusal::Limit),
            Trouble::Offline(why) => panic!("{why}"),
        }
    }

    /// 서버가 내 컴퓨터를 시켜 안쪽의 다른 곳에 말을 걸지 못함
    #[test]
    fn a_redirect_is_not_followed() {
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let to = other.local_addr().unwrap();
        let first = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", first.local_addr().unwrap());
        let done = std::thread::spawn(move || {
            let (mut stream, _) = first.accept().unwrap();
            let mut line = String::new();
            let mut lines = BufReader::new(stream.try_clone().unwrap());
            while lines.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let reply = format!(
                "HTTP/1.1 302 x\r\nLocation: http://{to}/v1/people\r\nContent-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            );
            stream.write_all(reply.as_bytes()).unwrap();
        });
        let keys = Keys::generate().unwrap();
        let trouble = Link::new(server)
            .call::<()>(&keys, "/v1/people", &())
            .unwrap_err();
        assert!(matches!(trouble, Trouble::Offline(_)));
        done.join().unwrap();
        assert!(other.accept().is_err(), "다른 곳에 붙음");
    }
}
