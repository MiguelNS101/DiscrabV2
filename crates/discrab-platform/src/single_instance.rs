//! IPC local de instância única (127.0.0.1:45790) para evitar janelas duplicadas
//! e encaminhar deep-links `discrab://join?ticket=...` direto para a janela ativa.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;
use tokio::sync::mpsc;

pub const SINGLE_INSTANCE_PORT: u16 = 45790;

#[derive(Debug, Clone)]
pub enum SingleInstanceEvent {
    Wake,
    Invite(String),
}

pub fn try_forward_to_running_instance(invite_arg: Option<&str>) -> bool {
    let addr: SocketAddr = format!("127.0.0.1:{}", SINGLE_INSTANCE_PORT)
        .parse()
        .unwrap();

    if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        let req = if let Some(inv) = invite_arg {
            let encoded = URL_SAFE_NO_PAD.encode(inv.as_bytes());
            format!(
                "GET /invite?b64={} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
                encoded
            )
        } else {
            "GET /wake HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n".to_string()
        };
        let _ = stream.write_all(req.as_bytes());
        let mut resp = [0u8; 64];
        let _ = stream.read(&mut resp);
        return true;
    }
    false
}

pub fn spawn_single_instance_listener(tx: mpsc::UnboundedSender<SingleInstanceEvent>) {
    std::thread::Builder::new()
        .name("discrab-single-instance".to_string())
        .spawn(move || {
            let mut listener = None;
            for _ in 0..20 {
                match TcpListener::bind(("127.0.0.1", SINGLE_INSTANCE_PORT)) {
                    Ok(l) => {
                        listener = Some(l);
                        break;
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(200)),
                }
            }
            let Some(listener) = listener else {
                return;
            };
            for incoming in listener.incoming().flatten() {
                let mut stream = incoming;
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut buf = [0u8; 4096];
                if let Ok(n) = stream.read(&mut buf) {
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if let Some(first_line) = req.lines().next() {
                        if let Some(pos) = first_line.find("b64=") {
                            let rest = &first_line[pos + 4..];
                            let b64 = rest.split([' ', '&']).next().unwrap_or("");
                            if let Ok(decoded) = URL_SAFE_NO_PAD.decode(b64) {
                                if let Ok(invite) = String::from_utf8(decoded) {
                                    let _ = tx.send(SingleInstanceEvent::Invite(invite));
                                }
                            }
                        } else {
                            let _ = tx.send(SingleInstanceEvent::Wake);
                        }
                    }
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK");
                }
            }
        })
        .ok();
}
