//! The viewer inside Neovim: `mdd --nvim` runs as an RPC job of the Lua plugin in `lua/mddog/`. It hosts a
//! `viewer::Session` in a Neovim window, as `viewer::view` hosts one in a terminal.

pub mod grid;
pub mod host;
pub mod keys;
pub mod msgpack;
pub mod rpc;
