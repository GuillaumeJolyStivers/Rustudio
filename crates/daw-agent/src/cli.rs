//! Ligne de commande : le pont MCP par l'entrée et la sortie standard, et les mêmes
//! commandes pour les scripts.

use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::http;
use crate::link::{Link, link_file};
use crate::mcp::{self, Call, Protocol, Reply};
use crate::server::PATH;
use crate::tools;

/// Assez pour que la personne réponde à une question, et pour un long rendu.
const PATIENCE: Duration = Duration::from_secs(300);
/// Après la fin de l'entrée, pour les réponses encore attendues.
const LAST_WAIT: Duration = Duration::from_secs(120);

const CLOSED: &str = "Rustudio cannot be reached. Ask the person to open Rustudio and turn on \
                      agent access, in File > Agents.";

const HELP: &str = "Controls an open Rustudio, once agent access is on (File > Agents).

  mcp                      MCP server on standard input and output
  tools [--json]           list the commands
  call <command> [json|-]  run one command; - reads its arguments from standard input

Example: call add_track '{\"kind\": \"drums\"}'";

/// Connexions ouvertes, par demande : une demande abandonnée ferme la sienne.
type Waiting = Mutex<HashMap<String, TcpStream>>;

/// Vrai si tout a réussi.
pub fn command_line(arguments: Vec<String>) -> bool {
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    match arguments[..] {
        ["mcp"] => bridge(),
        ["tools"] => {
            let lines = tools::ALL.iter();
            let lines = lines.map(|tool| format!("{}\n    {}\n", tool.name, tool.description()));
            print(&lines.collect::<String>())
        }
        ["tools", "--json"] => {
            let all: Vec<_> = tools::ALL.iter().map(tools::Tool::describe).collect();
            print(&format!("{:#}\n", Value::from(all)))
        }
        ["call", tool] => call(tool, "{}"),
        ["call", tool, "-"] => {
            let mut text = String::new();
            match std::io::stdin().read_to_string(&mut text) {
                Ok(_) => call(tool, &text),
                Err(error) => fail(&error.to_string()),
            }
        }
        ["call", tool, arguments] => call(tool, arguments),
        ["help" | "--help" | "-h"] => print(&format!("{HELP}\n")),
        _ => fail(HELP),
    }
}

/// Le lecteur a pu fermer le tuyau : ce n'est pas une panne.
fn print(text: &str) -> bool {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
    true
}

fn fail(text: &str) -> bool {
    let _ = writeln!(std::io::stderr(), "{text}");
    false
}

fn call(tool: &str, arguments: &str) -> bool {
    let Some(known) = tools::find(tool) else {
        return fail(&format!("unknown command {tool}; see: tools"));
    };
    let arguments = match serde_json::from_str::<Map<String, Value>>(arguments) {
        Ok(arguments) => arguments,
        Err(error) => return fail(&format!("arguments must be a JSON object: {error}")),
    };
    if let Err(error) = known.check(&arguments) {
        return fail(&error);
    }
    let call = Call {
        tool: tool.to_owned(),
        arguments,
        client: "command line".to_owned(),
    };
    let result = reach(call, |_| {});
    if result["isError"] == true {
        let text = result["content"][0]["text"].as_str();
        return fail(text.unwrap_or("the command failed"));
    }
    print(&format!("{:#}\n", result["structuredContent"]))
}

/// Confie la commande au Rustudio ouvert sur cet ordinateur.
fn reach(call: Call, opened: impl FnOnce(&TcpStream)) -> Value {
    match link_file().and_then(|path| Link::read(&path)) {
        Some(link) => forward(&link, call, opened),
        None => Reply::error(CLOSED).into_result(),
    }
}

/// Confie la commande à ce Rustudio et rend le résultat de `tools/call`. `opened` reçoit la
/// connexion : la fermer abandonne la demande. Bloquant.
pub fn forward(link: &Link, call: Call, opened: impl FnOnce(&TcpStream)) -> Value {
    let error = |text: &str| Reply::error(text).into_result();
    let Some(port) = link.port else {
        return error(CLOSED);
    };
    let message = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": call.tool,
        "arguments": call.arguments,
        "_meta": {
            mcp::META_VERSION: mcp::MODERN,
            mcp::META_CLIENT: {"name": call.client, "version": ""},
            mcp::META_CAPABILITIES: {}
        }
    }});
    let key = format!("Bearer {}", link.token);
    let headers = [
        ("Authorization", key.as_str()),
        ("MCP-Protocol-Version", mcp::MODERN),
        ("Mcp-Method", "tools/call"),
        ("Mcp-Name", &call.tool),
    ];
    let body = message.to_string();
    let answer = http::post(port, PATH, &headers, body.as_bytes(), PATIENCE, opened);
    match answer {
        Ok((200, body)) => {
            let mut answer: Value = serde_json::from_slice(&body).unwrap_or_default();
            match answer["result"].take() {
                Value::Null => error("Rustudio gave an unreadable answer"),
                result => result,
            }
        }
        // Un autre programme a pris ce port, ou l'accès vient d'être renouvelé.
        Ok(_) => error(CLOSED),
        Err(failure) if failure.kind() == std::io::ErrorKind::ConnectionRefused => error(CLOSED),
        Err(failure) => error(&format!("{CLOSED} ({failure})")),
    }
}

/// Une demande par ligne, une réponse par ligne, et rien d'autre sur la sortie. Le
/// protocole est tenu ici : un agent peut se connecter avant que Rustudio soit ouvert.
fn bridge() -> bool {
    let protocol = Arc::new(Protocol::default());
    let waiting = Arc::new(Waiting::default());
    // Se ferme quand la dernière réponse est partie.
    let (working, finished) = mpsc::channel::<()>();
    for line in std::io::stdin().lock().split(b'\n') {
        let Ok(line) = line else {
            break;
        };
        if line.trim_ascii().is_empty() {
            continue;
        }
        if abandon(&line, &waiting) {
            continue;
        }
        // La poignée de main dit le nom de l'agent : elle passe avant la suite.
        let long = is_call(&line);
        let (protocol, waiting) = (Arc::clone(&protocol), Arc::clone(&waiting));
        let working = working.clone();
        let work = move || {
            let _working = working;
            answer(&protocol, &waiting, &line);
        };
        if long {
            std::thread::spawn(work);
        } else {
            work();
        }
    }
    drop(working);
    let _ = finished.recv_timeout(LAST_WAIT);
    true
}

fn is_call(line: &[u8]) -> bool {
    let message: Value = serde_json::from_slice(line).unwrap_or_default();
    message["method"] == "tools/call"
}

fn answer(protocol: &Protocol, waiting: &Waiting, line: &[u8]) {
    let id = serde_json::from_slice::<Value>(line).unwrap_or_default()["id"].to_string();
    let open = || waiting.lock().unwrap_or_else(PoisonError::into_inner);
    let answer = protocol.answer(line, None, |call| {
        Ok(reach(call, |stream| {
            if let Ok(stream) = stream.try_clone() {
                open().insert(id.clone(), stream);
            }
        }))
    });
    open().remove(&id);
    if let Some(body) = answer.body {
        print(&format!("{body}\n"));
    }
}

/// Vrai si c'est une annulation ; la connexion fermée prévient Rustudio.
fn abandon(line: &[u8], waiting: &Waiting) -> bool {
    let message: Value = serde_json::from_slice(line).unwrap_or_default();
    if message["method"] != "notifications/cancelled" {
        return false;
    }
    let id = message["params"]["requestId"].to_string();
    let mut waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(stream) = waiting.remove(&id) {
        let _ = stream.shutdown(Shutdown::Both);
    }
    true
}
