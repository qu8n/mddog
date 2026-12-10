//! msgpack-rpc messages, as Neovim sends and takes them on a job's standard input and output.

use std::io::{self, Read};

use super::msgpack::{self, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Request { id: u64, method: String, args: Vec<Value> },
    Response { id: u64, error: Value, result: Value },
    Notify { method: String, args: Vec<Value> },
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("msgpack-rpc: {what}"))
}

/// Reads one message. An end of input before it starts is `UnexpectedEof`.
pub fn read(r: &mut impl Read) -> io::Result<Msg> {
    let Value::Array(a) = msgpack::decode(r)? else { return Err(bad("a message is not an array")) };
    let id = |v: &Value| v.as_i64().and_then(|n| u64::try_from(n).ok()).ok_or_else(|| bad("bad message id"));
    let name = |v: &Value| v.as_str().map(String::from).ok_or_else(|| bad("bad method name"));
    let args = |v: &Value| v.as_array().map(<[Value]>::to_vec).ok_or_else(|| bad("bad arguments"));
    match &a[..] {
        [Value::Int(0), i, m, p] => Ok(Msg::Request { id: id(i)?, method: name(m)?, args: args(p)? }),
        [Value::Int(1), i, e, r] => Ok(Msg::Response { id: id(i)?, error: e.clone(), result: r.clone() }),
        [Value::Int(2), m, p] => Ok(Msg::Notify { method: name(m)?, args: args(p)? }),
        _ => Err(bad("unknown message")),
    }
}

pub fn request(id: u64, method: &str, args: Vec<Value>) -> Vec<u8> {
    msgpack::to_bytes(&Value::Array(vec![Value::Int(0), Value::Int(id as i64), method.into(), Value::Array(args)]))
}

pub fn notify(method: &str, args: Vec<Value>) -> Vec<u8> {
    msgpack::to_bytes(&Value::Array(vec![Value::Int(2), method.into(), Value::Array(args)]))
}

pub fn respond(id: u64, error: Value, result: Value) -> Vec<u8> {
    msgpack::to_bytes(&Value::Array(vec![Value::Int(1), Value::Int(id as i64), error, result]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_read_back() {
        let b = request(7, "nvim_ui_send", vec!["x".into()]);
        assert_eq!(read(&mut &b[..]).unwrap(), Msg::Request { id: 7, method: "nvim_ui_send".into(), args: vec!["x".into()] });
        let b = notify("key", vec!["j".into()]);
        assert_eq!(read(&mut &b[..]).unwrap(), Msg::Notify { method: "key".into(), args: vec!["j".into()] });
        let b = respond(7, Value::Nil, Value::Bool(true));
        assert_eq!(read(&mut &b[..]).unwrap(), Msg::Response { id: 7, error: Value::Nil, result: Value::Bool(true) });
        assert!(read(&mut &msgpack::to_bytes(&Value::Int(3))[..]).is_err());
    }
}
