//! Ce qui relie un agent à Rustudio : la liste des commandes, le protocole MCP, un serveur
//! réservé à cet ordinateur, et la ligne de commande. Ne connaît ni le projet ni le moteur.
//!
//! Les textes sont en anglais : un agent les lit, pas la personne.

mod cli;
mod http;
mod link;
mod mcp;
mod server;
pub mod tools;

pub use cli::{command_line, forward};
pub use link::{Link, fresh_token, link_file};
pub use mcp::{Call, Reply};
pub use server::{Host, Server};
