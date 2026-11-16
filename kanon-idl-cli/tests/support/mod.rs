//! What every IDL's parity tests share: a value of each IDL type, and a Rust
//! value's shape read back off its `Debug` output.
//!
//! Rust has no reflection, so a test cannot ask a type for its fields. Its
//! derived `Debug` names them, though, in declaration order, and names an enum
//! value's variant. So a value encoded from the IDL, decoded by the Rust type
//! and printed, says which variant and which fields Rust read those bytes as --
//! and that is compared with what the IDL meant.

#![allow(dead_code)]

use kanon_idl_cli::{Idl, Kind, Type};
use serde_json::{json, Map, Value};
use std::fmt::Debug;

pub fn idl_at(path: &str) -> Idl {
    let full = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(path);
    let text = std::fs::read_to_string(&full)
        .unwrap_or_else(|_| panic!("{} is committed", full.display()));
    Idl::parse(&text).unwrap_or_else(|error| panic!("{path}: {error}"))
}

pub fn defined(name: &str) -> Type {
    Type::Defined {
        defined: name.to_owned(),
    }
}

/// A value of `ty`, every byte of it different from its neighbours' as far as
/// a counter allows, so two fields of one type swapped are two different
/// values. An enum takes `variant`, or its first.
pub fn sample(idl: &Idl, ty: &Type, counter: &mut u8, variant: Option<usize>) -> Value {
    let mut next = || {
        *counter = counter.wrapping_add(1);
        *counter
    };
    match ty {
        Type::Named(name) => match name.as_str() {
            "bool" => json!(next() % 2 == 1),
            "string" => json!(format!("s{}", next())),
            "account_id" => {
                let bytes: Vec<u8> = (0..32).map(|_| next()).collect();
                json!(hex::encode(bytes))
            }
            "u8" | "i8" => json!(next() % 100),
            _ => json!(u32::from(next()) * 1000 + 7),
        },
        Type::Array { array: (inner, n) } => {
            if matches!(inner.as_ref(), Type::Named(u8) if u8 == "u8") {
                let bytes: Vec<u8> = (0..*n).map(|_| next()).collect();
                return json!(hex::encode(bytes));
            }
            Value::Array((0..*n).map(|_| sample(idl, inner, counter, None)).collect())
        }
        Type::Vec { vec } => {
            if matches!(vec.as_ref(), Type::Named(u8) if u8 == "u8") {
                let bytes: Vec<u8> = (0..3).map(|_| next()).collect();
                return json!(hex::encode(bytes));
            }
            Value::Array((0..2).map(|_| sample(idl, vec, counter, None)).collect())
        }
        // Absent for every other one, so a struct of two options holds one of
        // each and both encodings meet the Rust type.
        Type::Option { option } => {
            if next() % 2 == 0 {
                Value::Null
            } else {
                sample(idl, option, counter, None)
            }
        }
        Type::Defined { defined } => {
            let def = idl.def(defined).expect("defined");
            match def.kind {
                Kind::Struct => fields(idl, &def.fields, counter),
                Kind::Enum => {
                    let variant = &def.variants[variant.unwrap_or(0)];
                    match (&variant.fields, &variant.tuple) {
                        (None, None) => json!(variant.name),
                        (Some(own), _) => {
                            json!({ variant.name.clone(): fields(idl, own, counter) })
                        }
                        (None, Some(types)) => json!({
                            variant.name.clone(): types
                                .iter()
                                .map(|ty| sample(idl, ty, counter, None))
                                .collect::<Vec<_>>()
                        }),
                    }
                }
            }
        }
    }
}

fn fields(idl: &Idl, fields: &[kanon_idl_cli::Field], counter: &mut u8) -> Value {
    let mut object = Map::new();
    for field in fields {
        object.insert(field.name.clone(), sample(idl, &field.ty, counter, None));
    }
    Value::Object(object)
}

/// The variant or type name a value's pretty `Debug` starts with, and the
/// field names at its top level, in order.
pub fn shape(value: &impl Debug) -> (String, Vec<String>) {
    let text = format!("{value:#?}");
    let head = text
        .lines()
        .next()
        .unwrap_or_default()
        .split([' ', '('])
        .next()
        .unwrap_or_default()
        .to_owned();
    let fields = text
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("    ")?;
            if rest.starts_with(' ') {
                return None;
            }
            let (name, _) = rest.split_once(':')?;
            name.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
                .then(|| name.to_owned())
        })
        .collect();
    (head, fields)
}

/// The field names the IDL gives a struct, or an enum's variant.
pub fn idl_fields(idl: &Idl, ty: &str, variant: Option<usize>) -> (String, Vec<String>) {
    let def = idl.def(ty).expect("defined");
    let (name, fields) = match variant {
        None => (def.name.clone(), Some(def.fields.clone())),
        Some(index) => {
            let variant = &def.variants[index];
            (variant.name.clone(), variant.fields.clone())
        }
    };
    (
        name,
        fields
            .unwrap_or_default()
            .into_iter()
            .map(|field| field.name)
            .collect(),
    )
}

/// That the IDL's type `name` and the Rust type `T` are the same thing: every
/// variant the IDL lists decodes into the variant of that name with those
/// fields, a variant index past the IDL's is no variant to Rust, and
/// re-encoding gives the IDL's bytes back.
pub fn same_type<T>(idl: &Idl, name: &str)
where
    T: borsh::BorshDeserialize + borsh::BorshSerialize + Debug,
{
    let def = idl.def(name).expect("defined");
    let variants: Vec<Option<usize>> = match def.kind {
        Kind::Struct => vec![None],
        Kind::Enum => (0..def.variants.len()).map(Some).collect(),
    };
    for variant in variants {
        let mut counter = 0;
        let value = sample(idl, &defined(name), &mut counter, variant);
        let bytes = idl
            .encode(&defined(name), &value)
            .expect("the IDL encodes its own sample");
        let rust = borsh::from_slice::<T>(&bytes).unwrap_or_else(|error| {
            panic!("{name} {value}: Rust refuses the IDL's bytes: {error}")
        });
        assert_eq!(
            shape(&rust),
            idl_fields(idl, name, variant),
            "{name}: Rust read the IDL's {value} as another shape"
        );
        assert_eq!(
            borsh::to_vec(&rust).expect("encodes"),
            bytes,
            "{name} {value}"
        );
        let decoded = idl
            .decode(&defined(name), &bytes)
            .unwrap_or_else(|error| panic!("{name}: the IDL cannot read its own bytes: {error}"));
        assert_eq!(
            idl.encode(&defined(name), &decoded).as_ref(),
            Ok(&bytes),
            "{name}: what the IDL decodes encodes back"
        );
    }
    if def.kind == Kind::Enum {
        let past = u8::try_from(def.variants.len()).expect("a byte indexes them");
        let error = borsh::from_slice::<T>(&[past]).expect_err("no variant past the IDL's");
        assert!(
            error.to_string().to_lowercase().contains("variant"),
            "{name}: index {past} fails for another reason than being no variant: {error}"
        );
    }
}
