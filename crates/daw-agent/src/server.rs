//! Serveur ouvert à cet ordinateur seulement, et à qui présente la clé.

use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use crate::http::{Refusal, Request, respond};
use crate::link::Link;
use crate::mcp::{Call, Mirror, Protocol, Reply};

pub const PATH: &str = "/mcp";
/// Port préféré : une configuration d'agent qui le nomme reste juste.
const PORT: u16 = 47_821;
const MAX_CONNECTIONS: usize = 16;
/// Un client qui n'écrit plus ne garde pas sa place.
const SILENCE: Duration = Duration::from_secs(10);

/// Ce qui fait les commandes. Appelé depuis plusieurs threads ; peut attendre.
pub trait Host: Send + Sync + 'static {
    /// `gone` : l'agent n'attend plus la réponse.
    fn call(&self, call: Call, gone: &dyn Fn() -> bool) -> Reply;
}

/// Serveur en marche. Le détruire l'arrête.
pub struct Server {
    port: u16,
    stopped: Arc<AtomicBool>,
}

impl Server {
    pub fn start(token: String, host: Arc<dyn Host>) -> Result<Self, String> {
        let listen = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port));
        // Déjà pris, sans doute par un autre Rustudio : n'importe lequel.
        let listener = listen(PORT).or_else(|_| listen(0));
        let listener = listener.map_err(|error| error.to_string())?;
        let address = listener.local_addr().map_err(|error| error.to_string())?;
        let stopped = Arc::new(AtomicBool::new(false));
        let door = Arc::new(Door {
            link: Link {
                port: Some(address.port()),
                token,
            },
            port: address.port(),
            protocol: Protocol::default(),
            host,
            stopped: Arc::clone(&stopped),
            open: AtomicUsize::new(0),
        });
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if door.stopped.load(Ordering::Acquire) {
                    return;
                }
                let Ok(stream) = stream else {
                    // Trop de fichiers ouverts, par exemple : ne pas tourner à vide.
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                };
                if door.open.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                    door.open.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let door = Arc::clone(&door);
                std::thread::spawn(move || {
                    let _place = Place(&door.open);
                    door.serve(&stream);
                });
            }
        });
        Ok(Self {
            port: address.port(),
            stopped,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}{PATH}", self.port)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        // Réveille le thread qui attend une connexion.
        let address = (Ipv4Addr::LOCALHOST, self.port).into();
        let _ = TcpStream::connect_timeout(&address, Duration::from_millis(200));
    }
}

/// Rend la place d'une connexion, même après une panique.
struct Place<'a>(&'a AtomicUsize);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Door {
    link: Link,
    port: u16,
    protocol: Protocol,
    host: Arc<dyn Host>,
    stopped: Arc<AtomicBool>,
    open: AtomicUsize,
}

impl Door {
    /// Avant de lire le corps : qui demande, et d'où.
    fn check(&self, request: &Request) -> Result<(), Refusal> {
        // Une page web n'a rien à faire ici, même sous un nom qui mène à cet ordinateur.
        let names = ["127.0.0.1", "localhost"].map(|name| format!("{name}:{}", self.port));
        let named = request.header("host").unwrap_or_default();
        if request.header("origin").is_some() || !names.iter().any(|name| name == named) {
            return Err((403, "only programs on this computer may connect"));
        }
        let given = request.header("authorization").unwrap_or_default();
        let key = given.split_once(' ');
        let key = key.filter(|(kind, _)| kind.eq_ignore_ascii_case("bearer"));
        if !key.is_some_and(|(_, key)| self.link.accepts(key.trim())) {
            return Err((401, "missing or wrong key"));
        }
        if request.path != PATH {
            return Err((404, "the endpoint is /mcp"));
        }
        if request.method != "POST" {
            return Err((405, "only POST is supported"));
        }
        Ok(())
    }

    fn serve(&self, stream: &TcpStream) {
        let quiet = stream
            .set_read_timeout(Some(SILENCE))
            .and_then(|()| stream.set_write_timeout(Some(SILENCE)));
        if quiet.is_err() {
            return;
        }
        let (status, body) = match Request::read(stream, |request| self.check(request)) {
            Ok(request) => {
                let mirror = Mirror {
                    version: request.header("mcp-protocol-version"),
                    method: request.header("mcp-method"),
                    name: request.header("mcp-name"),
                };
                let answer = self.protocol.answer(&request.body, Some(mirror), |call| {
                    if self.stopped.load(Ordering::Acquire) {
                        return Ok(Reply::error("access was turned off").into_result());
                    }
                    Ok(self.host.call(call, &|| is_gone(stream)).into_result())
                });
                let body = answer.body.map_or(String::new(), |body| body.to_string());
                (answer.status, body)
            }
            Err((status, reason)) => (status, serde_json::json!({"error": reason}).to_string()),
        };
        // L'agent a pu partir.
        let _ = respond(stream, status, body.as_bytes());
    }
}

/// Vrai si l'autre bout a fermé la connexion.
fn is_gone(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return true;
    }
    let seen = stream.peek(&mut [0]);
    let _ = stream.set_nonblocking(false);
    match seen {
        Ok(count) => count == 0,
        Err(error) => error.kind() != std::io::ErrorKind::WouldBlock,
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use serde_json::json;

    use super::*;

    struct Echo;

    impl Host for Echo {
        fn call(&self, call: Call, _: &dyn Fn() -> bool) -> Reply {
            Reply {
                result: Ok(json!({"tool": call.tool})),
                audio: None,
            }
        }
    }

    fn status(port: u16, text: &str) -> u16 {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.write_all(text.as_bytes()).unwrap();
        let mut answer = String::new();
        // Un refus peut couper avant que tout soit lu.
        let _ = stream.read_to_string(&mut answer);
        answer.split(' ').nth(1).unwrap().parse().unwrap()
    }

    #[test]
    fn only_this_computer_with_the_key_gets_in() {
        let server = Server::start("clef".to_owned(), Arc::new(Echo)).unwrap();
        let port = server.port();
        let body =
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_project"}}"#;
        let ask = |first: &str, headers: &str| {
            let length = body.len();
            let text =
                format!("{first} HTTP/1.1\r\n{headers}Content-Length: {length}\r\n\r\n{body}");
            status(port, &text)
        };
        let host = format!("Host: 127.0.0.1:{port}\r\n");
        let key = "Authorization: Bearer clef\r\n";
        assert_eq!(ask("POST /mcp", &format!("{host}{key}")), 200);
        assert_eq!(ask("POST /mcp", &host), 401);
        let wrong = format!("{host}Authorization: Bearer clé\r\n");
        assert_eq!(ask("POST /mcp", &wrong), 401);
        // Une page web, avec ou sans détournement de nom.
        let page = format!("{host}{key}Origin: http://exemple.fr\r\n");
        assert_eq!(ask("POST /mcp", &page), 403);
        let renamed = format!("Host: exemple.fr:{port}\r\n{key}");
        assert_eq!(ask("POST /mcp", &renamed), 403);
        assert_eq!(ask("GET /mcp", &format!("{host}{key}")), 405);
        assert_eq!(ask("POST /autre", &format!("{host}{key}")), 404);
        let huge = format!("POST /mcp HTTP/1.1\r\n{host}{key}Content-Length: 99999999999\r\n\r\n");
        assert_eq!(status(port, &huge), 413);
        assert_eq!(status(port, "n'importe quoi\r\n\r\n"), 403);
        drop(server);
        std::thread::sleep(Duration::from_millis(100));
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    }
}
