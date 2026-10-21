//! `kanon-idl`: the command line an IDL makes of its program.
//!
//! ```text
//! kanon-idl <IDL> calls
//! kanon-idl <IDL> call <NAME> --program <ID> [--<INPUT> <VALUE>]...
//! kanon-idl <IDL> encode <TYPE> <JSON>
//! kanon-idl <IDL> decode <TYPE> <0xHEX|BASE64>
//! kanon-idl <IDL> event <SELECTOR> <0xHEX|BASE64>
//! ```
//!
//! `call` prints the transaction's parts as JSON -- the actor the message is
//! sent to, every actor to declare, the accounts that sign, and the message --
//! and sends nothing: signing and sending are the wallet's. Account ids print
//! in base58, as LEZ's RPC takes them, and bytes in hex.

use base64::Engine as _;
use kanon_idl_cli::{account_id, ActorId, Idl, Type};
use serde_json::{json, Map, Value};
use std::fmt::Write as _;
use std::process::ExitCode;

const USAGE: &str = "usage:
  kanon-idl <IDL> calls
  kanon-idl <IDL> call <NAME> --program <ID> [--<INPUT> <VALUE>]...
  kanon-idl <IDL> encode <TYPE> <JSON>
  kanon-idl <IDL> decode <TYPE> <0xHEX|BASE64>
  kanon-idl <IDL> event <SELECTOR> <0xHEX|BASE64>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("kanon-idl: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<String, String> {
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        return Ok(USAGE.to_owned());
    }
    let [path, command, rest @ ..] = args else {
        return Err(USAGE.to_owned());
    };
    let text = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    let idl = Idl::parse(&text).map_err(|error| format!("{path}: {error}"))?;
    match (command.as_str(), rest) {
        ("calls", []) => Ok(calls(&idl)),
        ("call", [name, options @ ..]) => call(&idl, name, options),
        ("encode", [ty, value]) => {
            let value: Value =
                serde_json::from_str(value).map_err(|error| format!("not JSON: {error}"))?;
            idl.encode(&named(ty), &value)
                .map(|bytes| format!("0x{}", hex::encode(bytes)))
                .map_err(|error| error.to_string())
        }
        ("decode", [ty, data]) => {
            let value = idl
                .decode(&named(ty), &bytes(data)?)
                .map_err(|error| error.to_string())?;
            Ok(pretty(&value))
        }
        ("event", [selector, data]) => {
            let selector =
                hex::decode(selector).map_err(|_| format!("selector {selector:?} is not hex"))?;
            let (name, value) = idl
                .decode_event(&selector, &bytes(data)?)
                .map_err(|error| error.to_string())?;
            Ok(pretty(&json!({ "event": name, "data": value })))
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// A type named on the command line: a primitive, or a type the IDL defines.
fn named(name: &str) -> Type {
    if name.chars().next().is_some_and(char::is_uppercase) {
        Type::Defined {
            defined: name.to_owned(),
        }
    } else {
        Type::Named(name.to_owned())
    }
}

/// `0x`-prefixed hex, as `encode` prints bytes, or else base64, as LEZ's
/// indexer serves them. The prefix is required: `deadbeef` is valid as both,
/// and the two read as different bytes.
fn bytes(data: &str) -> Result<Vec<u8>, String> {
    match data.strip_prefix("0x") {
        Some(digits) => hex::decode(digits).map_err(|_| format!("{data:?} is not hex")),
        None => base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| format!("{data:?} is not base64; prefix hex with 0x")),
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("JSON prints")
}

fn calls(idl: &Idl) -> String {
    let mut out = format!("{} v{}\n", idl.name, idl.version);
    for call in &idl.calls {
        let inputs = idl.inputs(call).expect("checked when parsed");
        write!(out, "\n  {}", call.name).expect("writing to a String");
        for (name, ty) in inputs {
            write!(out, " --{} <{ty}>", name.replace('_', "-")).expect("writing to a String");
        }
        if !call.docs.is_empty() {
            write!(out, "\n      {}", call.docs).expect("writing to a String");
        }
    }
    out
}

fn call(idl: &Idl, name: &str, options: &[String]) -> Result<String, String> {
    let decl = idl.call_decl(name).map_err(|error| error.to_string())?;
    let types = idl.inputs(decl).map_err(|error| error.to_string())?;
    let mut program = None;
    let mut inputs = Map::new();
    let mut options = options.iter();
    while let Some(flag) = options.next() {
        let key = flag
            .strip_prefix("--")
            .ok_or_else(|| format!("{flag:?} is not an option"))?
            .replace('-', "_");
        let raw = options
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?;
        if key == "program" {
            if program.is_some() {
                return Err(format!("{flag} is given twice"));
            }
            program = Some(account_id(&Value::String(raw.clone())).map_err(|e| e.to_string())?);
            continue;
        }
        let ty = types
            .iter()
            .find(|(input, _)| *input == key)
            .map(|(_, ty)| ty)
            .ok_or_else(|| format!("call {name} takes no input {key}"))?;
        let value = if ty.takes_text() {
            Value::String(raw.clone())
        } else {
            serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.clone()))
        };
        if inputs.insert(key, value).is_some() {
            return Err(format!("{flag} is given twice"));
        }
    }
    let program = program.ok_or("--program <ID> names the program's account")?;
    let built = idl
        .call(name, &program, &inputs)
        .map_err(|error| error.to_string())?;
    let actor = |id: &ActorId| {
        json!({
            "account": bs58::encode(id.account).into_string(),
            "program": bs58::encode(id.program).into_string(),
        })
    };
    Ok(pretty(&json!({
        "call": name,
        "to": actor(&built.to),
        "actors": built.actors.iter().map(actor).collect::<Vec<_>>(),
        "signers": built.signers.iter().map(|s| bs58::encode(s).into_string()).collect::<Vec<_>>(),
        "message": hex::encode(&built.message),
    })))
}
