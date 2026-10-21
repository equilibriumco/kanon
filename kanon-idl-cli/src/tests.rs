//! The codec on hand-written bytes, each worked out from borsh's rules rather
//! than from this code: little-endian integers, a `u32` length before a vector
//! or a string, one tag byte for an option or an enum variant.

use super::{Error, Idl, Type};
use serde_json::{json, Value};

fn idl(types: &Value) -> Idl {
    Idl::parse(
        &json!({
            "idl": "kanon-lez-0.4",
            "name": "t",
            "version": "0",
            "encoding": "borsh",
            "message": "M",
            "pda": { "seed": super::SEED_FORMULA, "address": super::ADDRESS_FORMULA },
            "event_selector": "sha256(\"t::\" || name)[0..8]",
            "actors": [],
            "calls": [],
            "types": types,
        })
        .to_string(),
    )
    .expect("a valid IDL")
}

fn sample() -> Idl {
    idl(&json!([
        {
            "name": "M",
            "kind": "enum",
            "variants": [
                { "name": "Unit" },
                { "name": "Named", "fields": [
                    { "name": "a", "type": "u16" },
                    { "name": "b", "type": { "option": "u8" } },
                ] },
                { "name": "Tuple", "tuple": [{ "defined": "S" }] },
            ],
        },
        {
            "name": "S",
            "kind": "struct",
            "fields": [
                { "name": "id", "type": { "array": ["u8", 4] } },
                { "name": "list", "type": { "vec": { "array": ["u8", 2] } } },
                { "name": "flag", "type": "bool" },
                { "name": "big", "type": "u128" },
            ],
        },
    ]))
}

fn m() -> Type {
    Type::Defined {
        defined: "M".to_owned(),
    }
}

#[test]
fn a_unit_variant_is_its_index() {
    assert_eq!(sample().encode(&m(), &json!("Unit")), Ok(vec![0]));
}

#[test]
fn named_fields_follow_the_index_in_declaration_order() {
    // 1, then a = 0x0102 little-endian, then Some(7).
    assert_eq!(
        sample().encode(&m(), &json!({ "Named": { "b": 7, "a": 258 } })),
        Ok(vec![1, 0x02, 0x01, 1, 7])
    );
    assert_eq!(
        sample().encode(&m(), &json!({ "Named": { "a": 1, "b": null } })),
        Ok(vec![1, 1, 0, 0])
    );
}

#[test]
fn a_tuple_variant_carries_its_struct() {
    let bytes = sample()
        .encode(
            &m(),
            &json!({ "Tuple": [{ "id": "AB", "list": "0a0b,0c0d", "flag": true, "big": "1" }] }),
        )
        .expect("encodes");
    let mut want = vec![
        2, b'A', b'B', 0, 0, 2, 0, 0, 0, 0x0a, 0x0b, 0x0c, 0x0d, 1, 1,
    ];
    want.extend([0; 15]);
    assert_eq!(bytes, want);
}

#[test]
fn a_byte_array_takes_hex_of_its_length_or_shorter_text() {
    let s = sample();
    let id = Type::Array {
        array: (Box::new(Type::Named("u8".to_owned())), 4),
    };
    assert_eq!(s.encode(&id, &json!("0x01020304")), Ok(vec![1, 2, 3, 4]));
    assert_eq!(s.encode(&id, &json!("01020304")), Ok(vec![1, 2, 3, 4]));
    assert_eq!(s.encode(&id, &json!("BTC")), Ok(vec![b'B', b'T', b'C', 0]));
    assert_eq!(s.encode(&id, &json!([9, 8, 7, 6])), Ok(vec![9, 8, 7, 6]));
    assert!(s.encode(&id, &json!("TOOLONG")).is_err());
}

#[test]
fn what_decodes_encodes_back_to_the_same_bytes() {
    let s = sample();
    for value in [
        json!("Unit"),
        json!({ "Named": { "a": 65535, "b": 3 } }),
        json!({ "Tuple": [{ "id": "deadbeef", "list": [], "flag": false, "big": "340282366920938463463374607431768211455" }] }),
    ] {
        let bytes = s.encode(&m(), &value).expect("encodes");
        let decoded = s.decode(&m(), &bytes).expect("decodes");
        assert_eq!(s.encode(&m(), &decoded), Ok(bytes), "{value}");
    }
}

#[test]
fn decoding_refuses_short_and_trailing_bytes_and_unknown_variants() {
    let s = sample();
    assert!(s.decode(&m(), &[1, 0]).is_err());
    assert!(s.decode(&m(), &[0, 0]).is_err());
    assert!(s.decode(&m(), &[3]).is_err());
}

#[test]
fn encoding_refuses_unknown_and_missing_fields_and_out_of_range_integers() {
    let s = sample();
    assert!(s
        .encode(&m(), &json!({ "Named": { "a": 1, "b": null, "c": 0 } }))
        .is_err());
    assert!(s.encode(&m(), &json!({ "Named": { "a": 1 } })).is_err());
    assert!(s
        .encode(&m(), &json!({ "Named": { "a": 65536, "b": null } }))
        .is_err());
    assert!(s.encode(&m(), &json!("Nothing")).is_err());
}

#[test]
fn an_idl_in_another_format_or_codec_is_refused() {
    let base = json!({
        "idl": "kanon-lez-0.4",
        "name": "t",
        "version": "0",
        "encoding": "borsh",
        "message": "M",
        "pda": { "seed": super::SEED_FORMULA, "address": super::ADDRESS_FORMULA },
        "actors": [],
        "calls": [],
        "types": [{ "name": "M", "kind": "enum", "variants": [{ "name": "A" }] }],
    });
    assert!(Idl::parse(&base.to_string()).is_ok());
    for (key, value) in [
        ("idl", json!("spel")),
        ("encoding", json!("risc0-serde")),
        ("message", json!("Missing")),
    ] {
        let mut changed = base.clone();
        changed[key] = value;
        assert!(
            matches!(Idl::parse(&changed.to_string()), Err(Error(_))),
            "{key}"
        );
    }
}

/// An IDL of one actor-addressed call, with `actors`, `calls` and `types`
/// replaced as given.
fn with(actors: &Value, calls: &Value, types: &Value) -> Result<Idl, Error> {
    Idl::parse(
        &json!({
            "idl": "kanon-lez-0.4",
            "name": "t",
            "version": "0",
            "encoding": "borsh",
            "message": "M",
            "pda": { "seed": super::SEED_FORMULA, "address": super::ADDRESS_FORMULA },
            "actors": actors,
            "calls": calls,
            "types": types,
        })
        .to_string(),
    )
}

fn one_variant() -> Value {
    json!([{ "name": "M", "kind": "enum", "variants": [{ "name": "A" }] }])
}

#[test]
fn an_option_of_an_option_is_refused() {
    // Its `Some(None)` would print as `null`, and encode back as `None`.
    let nested = json!([{
        "name": "M",
        "kind": "struct",
        "fields": [{ "name": "f", "type": { "option": { "option": "u8" } } }],
    }]);
    assert!(with(&json!([]), &json!([]), &nested).is_err());
    let single = json!([{
        "name": "M",
        "kind": "struct",
        "fields": [{ "name": "f", "type": { "option": "u8" } }],
    }]);
    assert!(with(&json!([]), &json!([]), &single).is_ok());
}

#[test]
fn a_call_that_declares_an_actor_twice_is_refused() {
    let actors = json!([{ "name": "s", "account": { "input": "signer" }, "signs": true }]);
    let call =
        |declared: Value| json!([{ "name": "c", "message": ["A"], "to": "s", "actors": declared }]);
    assert!(with(&actors, &call(json!(["s"])), &one_variant()).is_ok());
    assert!(with(&actors, &call(json!(["s", "s"])), &one_variant()).is_err());
}

#[test]
fn an_actor_whose_address_derives_from_itself_is_refused() {
    let pda = |name: &str, from: &str| json!({ "name": name, "account": { "pda": { "name": name, "value": [{ "actor": from }] } } });
    let fine = json!([
        { "name": "a", "account": { "pda": { "name": "a", "value": [] } } },
        pda("b", "a"),
    ]);
    assert!(with(&fine, &json!([]), &one_variant()).is_ok());
    let cycle = json!([pda("a", "b"), pda("b", "a")]);
    assert!(with(&cycle, &json!([]), &one_variant()).is_err());
}

#[test]
fn the_pda_formulas_are_computed_as_stated() {
    // sha256(u32_le(1) || "N" || 0x00), and the address over it for the
    // program 00 01 .. 1f, each computed independently of this crate with
    // Python's hashlib. The tests beside the IDLs check the same formulas
    // against LEZ's own derivation.
    let seed = super::pda_seed(b"N", &[0]);
    assert_eq!(
        hex::encode(seed),
        "c0acfb753632bb8dd0a0b7fd834cb58976c138c2a0b31df123fa24b6ca45e650"
    );
    let program: [u8; 32] = core::array::from_fn(|i| u8::try_from(i).expect("under 32"));
    assert_eq!(
        hex::encode(super::pda_address(&program, &seed)),
        "77fe711e109d56b8dd42380f13e14d0da5db0e912b7dcb3dc5323ec59ab8a54f"
    );
}
