//! Le peu de HTTP qu'il faut entre deux programmes du même ordinateur : une demande et une
//! réponse par connexion.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::time::Duration;

/// Au-delà, ce n'est plus une demande raisonnable.
const MAX_HEAD: u64 = 32 * 1024;
const MAX_BODY: usize = 8 * 1024 * 1024;
/// Un extrait rendu peut peser quelques mégaoctets.
const MAX_ANSWER: usize = 64 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// Noms en minuscules.
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Demande refusée avant d'être comprise : code et raison.
pub type Refusal = (u16, &'static str);

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let mut found = headers.iter().filter(|(known, _)| known == name);
    found.next().map(|(_, value)| value.as_str())
}

/// Première ligne, puis en-têtes.
fn read_head(reader: &mut impl BufRead) -> io::Result<(String, Vec<(String, String)>)> {
    let mut head = reader.take(MAX_HEAD);
    let mut line = || {
        let mut line = String::new();
        head.read_line(&mut line)?;
        if !line.ends_with('\n') {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        io::Result::Ok(line.trim_end_matches(['\r', '\n']).to_owned())
    };
    let first = line()?;
    let mut headers = Vec::new();
    loop {
        let line = line()?;
        if line.is_empty() {
            return Ok((first, headers));
        }
        let (name, value) = line.split_once(':').ok_or(io::ErrorKind::InvalidData)?;
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }

    /// `check` voit les en-têtes avant que le corps ne soit lu.
    pub fn read(
        stream: &TcpStream,
        check: impl FnOnce(&Self) -> Result<(), Refusal>,
    ) -> Result<Self, Refusal> {
        let mut reader = BufReader::new(stream);
        let (first, headers) = read_head(&mut reader).map_err(|_| (400, "malformed request"))?;
        let mut words = first.split(' ');
        let (method, path) = (words.next(), words.next());
        let mut request = Self {
            method: method.unwrap_or_default().to_owned(),
            path: path.unwrap_or_default().to_owned(),
            headers,
            body: Vec::new(),
        };
        check(&request)?;
        if request.header("transfer-encoding").is_some() {
            return Err((411, "Content-Length is required"));
        }
        let length = request.header("content-length").unwrap_or("0").parse();
        let length: usize = length.map_err(|_| (400, "malformed Content-Length"))?;
        if length > MAX_BODY {
            return Err((413, "request too large"));
        }
        if request.header("expect").is_some() {
            let mut stream = stream;
            let told = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
            told.map_err(|_| (400, "connection lost"))?;
        }
        request.body = vec![0; length];
        let body = reader.read_exact(&mut request.body);
        body.map_err(|_| (400, "incomplete body"))?;
        Ok(request)
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Content Too Large",
        _ => "Error",
    }
}

pub fn respond(mut stream: &TcpStream, status: u16, body: &[u8]) -> io::Result<()> {
    let extra = match status {
        401 => "WWW-Authenticate: Bearer\r\n",
        405 => "Allow: POST\r\n",
        _ => "",
    };
    let kind = if body.is_empty() {
        ""
    } else {
        "Content-Type: application/json\r\n"
    };
    let head = format!(
        "HTTP/1.1 {status} {}\r\n{kind}{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

/// Envoie une demande à Rustudio et rend le code et le corps de la réponse. Bloquant.
pub fn post(
    port: u16,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    patience: Duration,
    opened: impl FnOnce(&TcpStream),
) -> io::Result<(u16, Vec<u8>)> {
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into();
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
    opened(&stream);
    stream.set_read_timeout(Some(patience))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut head = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n\
         Connection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    let mut reader = BufReader::new(stream);
    let (first, headers) = read_head(&mut reader)?;
    let status = first.split(' ').nth(1).and_then(|code| code.parse().ok());
    let length = header(&headers, "content-length").and_then(|length| length.parse().ok());
    let (Some(status), Some(length)) = (status, length) else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    if length > MAX_ANSWER {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok((status, body))
}
