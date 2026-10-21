//! A Kanon LEZ 0.4 IDL, read: calls encoded from it, state and events decoded
//! by it.
//!
//! On LEZ 0.4 a transaction delivers one message to one actor -- an account as
//! one program sees it -- and declares every public actor its execution
//! touches. An IDL in this format (`"idl": "kanon-lez-0.4"`, `IDL.md`) says,
//! per program, what those three things are for each call: the borsh message,
//! the actor it is addressed to, and the actors it must declare, with the
//! addresses derived from the file's own formulas. It also gives the types of
//! each actor's state and of each event, so what the chain hands back can be
//! read by the same file.
//!
//! SPEL's IDL described LEZ 0.2's instructions over account lists, and SPEL has
//! no 0.3 or 0.4 support (`logos-kanon-dev#98`), so this format is Kanon's own.
//! It keeps SPEL's spelling of types (`{"array": ["u8", 32]}`, `{"vec": ..}`,
//! `{"option": ..}`, `{"defined": ..}`) so a reader of one reads the other.
//!
//! Nothing here knows a Kanon program. The tests beside it are what tie each
//! committed IDL to the Rust it describes.
#![forbid(unsafe_code)]

use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The format this crate reads, as an IDL names it in its `idl` field.
pub const FORMAT: &str = "kanon-lez-0.4";

/// The PDA seed formula an IDL must state, which is the one [`Idl::call`]
/// computes.
pub const SEED_FORMULA: &str = "sha256(u32_le(len(name)) || name || value)";

/// LEZ's public PDA formula (`AccountId::for_public_pda`), as an IDL must state
/// it.
pub const ADDRESS_FORMULA: &str =
    "sha256(\"/LEE/v0.2/AccountId/PDA/\" || 8 zero bytes || program || seed)";

/// The 32-byte domain prefix [`ADDRESS_FORMULA`] spells out.
const PDA_PREFIX: &[u8; 32] = b"/LEE/v0.2/AccountId/PDA/\x00\x00\x00\x00\x00\x00\x00\x00";

/// Why an IDL, or something asked of it, was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl Error {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

macro_rules! bail {
    ($($arg:tt)*) => { return Err(Error::new(format!($($arg)*))) };
}

/// A type, as the IDL spells it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Type {
    /// `u8` to `u128`, `i8` to `i128`, `bool`, `string`, or `account_id` (32
    /// bytes, written base58 or hex).
    Named(String),
    /// `{"array": [T, n]}`: exactly `n` of `T`, no length prefix.
    Array { array: (Box<Type>, usize) },
    /// `{"vec": T}`: a `u32` little-endian length, then that many `T`.
    Vec { vec: Box<Type> },
    /// `{"option": T}`: `0`, or `1` then a `T`.
    Option { option: Box<Type> },
    /// `{"defined": "Name"}`: a type in the IDL's `types`.
    Defined { defined: String },
}

impl Type {
    fn is_u8(&self) -> bool {
        matches!(self, Self::Named(name) if name == "u8")
    }

    /// Whether a command-line value for this type is taken as written, rather
    /// than parsed as JSON first: the scalars, and byte strings.
    #[must_use]
    pub fn takes_text(&self) -> bool {
        match self {
            Self::Named(_) => true,
            Self::Array { array: (inner, _) } => inner.is_u8(),
            Self::Vec { vec } => vec.is_u8(),
            Self::Option { .. } | Self::Defined { .. } => false,
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(name) => f.write_str(name),
            Self::Array { array: (inner, n) } => write!(f, "[{inner}; {n}]"),
            Self::Vec { vec } => write!(f, "Vec<{vec}>"),
            Self::Option { option } => write!(f, "Option<{option}>"),
            Self::Defined { defined } => f.write_str(defined),
        }
    }
}

/// A named field.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Type,
    /// For a call's own input only: a path into another input it is read
    /// from, `"trust.feed_id"`, rather than given.
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub docs: String,
}

/// One variant of an enum: a unit, named fields, or a tuple.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variant {
    pub name: String,
    #[serde(default)]
    pub fields: Option<Vec<Field>>,
    #[serde(default)]
    pub tuple: Option<Vec<Type>>,
    #[serde(default)]
    pub docs: String,
}

/// Whether a type is a struct or an enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Struct,
    Enum,
}

/// A type the IDL defines. Borsh encodes a struct as its fields in order, and
/// an enum as its variant's index, as one byte, then the variant's fields.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeDef {
    pub name: String,
    pub kind: Kind,
    #[serde(default)]
    pub fields: Vec<Field>,
    #[serde(default)]
    pub variants: Vec<Variant>,
    #[serde(default)]
    pub docs: String,
}

/// Where an actor's account comes from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Account {
    /// The caller names it, as the input of this name: an `account_id`.
    Input(String),
    /// A PDA of the actor's program, from a seed name and value.
    Pda(Pda),
}

/// A PDA: [`SEED_FORMULA`] over `name` and the concatenated `value`, then
/// [`ADDRESS_FORMULA`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pda {
    pub name: String,
    pub value: Vec<SeedPart>,
}

/// One part of a PDA seed's value.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SeedPart {
    /// An input's borsh encoding.
    Input(String),
    /// Another actor's 32-byte account id.
    Actor(String),
}

/// What an actor's account holds for its program.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    /// The borsh type of the state, when there is one.
    #[serde(rename = "type")]
    pub ty: String,
    /// What an empty state means.
    #[serde(default)]
    pub empty: Option<String>,
    /// Raw byte strings the state may hold instead, and what each means.
    #[serde(default)]
    pub raw: BTreeMap<String, String>,
}

/// An actor: an account, as one program sees it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actor {
    pub name: String,
    #[serde(default)]
    pub docs: String,
    pub account: Account,
    /// The input naming the program this actor belongs to, when it is not the
    /// IDL's own program.
    #[serde(default)]
    pub program: Option<String>,
    /// Whether the account must sign a transaction that declares it.
    #[serde(default)]
    pub signs: bool,
    #[serde(default)]
    pub state: Option<State>,
}

/// Something a transaction may send.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub name: String,
    #[serde(default)]
    pub docs: String,
    /// The variant path from the IDL's message type to the call's own
    /// variant: `["Admin", "RegisterFeed"]` is `Message::Admin(AdminCall::RegisterFeed {..})`.
    pub message: Vec<String>,
    /// Inputs beyond the variant's own fields, which address actors.
    #[serde(default)]
    pub inputs: Vec<Field>,
    /// The actor the message is delivered to.
    pub to: String,
    /// Every actor the transaction must declare, in order.
    pub actors: Vec<String>,
}

/// A message only the program sends itself.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Internal {
    pub message: Vec<String>,
    #[serde(default)]
    pub docs: String,
}

/// An event: a struct of the same name, under a selector.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub name: String,
    /// The selector, hex: the IDL's `event_selector` formula over `name`.
    pub selector: String,
}

/// The formulas an IDL states, which must be the ones this crate computes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Formulas {
    pub seed: String,
    pub address: String,
}

/// An IDL in the `kanon-lez-0.4` format.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Idl {
    pub idl: String,
    pub name: String,
    pub version: String,
    pub encoding: String,
    #[serde(default)]
    pub docs: String,
    /// The type every message the program accepts is a variant of.
    pub message: String,
    pub pda: Formulas,
    /// `sha256("<namespace>" || name)[0..8]`.
    #[serde(default)]
    pub event_selector: Option<String>,
    pub actors: Vec<Actor>,
    pub calls: Vec<Call>,
    #[serde(default)]
    pub internal: Vec<Internal>,
    #[serde(default)]
    pub events: Vec<Event>,
    pub types: Vec<TypeDef>,
}

/// A 32-byte account id.
pub type AccountId = [u8; 32];

/// A call's inputs, each with its type.
type Typed<'a> = BTreeMap<&'a str, (&'a Type, &'a Value)>;

/// An actor, resolved: an account and the program it is seen by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActorId {
    pub account: AccountId,
    pub program: AccountId,
}

/// A call, built: what a transaction carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    /// The actor the message is delivered to.
    pub to: ActorId,
    /// Every actor to declare, in the IDL's order.
    pub actors: Vec<ActorId>,
    /// The borsh-encoded message.
    pub message: Vec<u8>,
    /// The accounts that must sign, beyond the fee payer.
    pub signers: Vec<AccountId>,
}

impl Idl {
    /// Reads and checks an IDL.
    ///
    /// # Errors
    ///
    /// When the text is not an IDL in this format, states a formula this crate
    /// does not compute, names something it does not define, or states an
    /// event selector its formula does not give.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let idl: Self = serde_json::from_str(text)
            .map_err(|error| Error::new(format!("not an IDL: {error}")))?;
        idl.check()?;
        Ok(idl)
    }

    fn check(&self) -> Result<(), Error> {
        if self.idl != FORMAT {
            bail!("format {:?}, this reads {FORMAT:?}", self.idl);
        }
        if self.encoding != "borsh" {
            bail!("encoding {:?}, this reads borsh", self.encoding);
        }
        if self.pda.seed != SEED_FORMULA || self.pda.address != ADDRESS_FORMULA {
            bail!("PDA formulas other than {SEED_FORMULA:?} and {ADDRESS_FORMULA:?}");
        }
        unique(self.types.iter().map(|t| &t.name), "type")?;
        unique(self.actors.iter().map(|a| &a.name), "actor")?;
        unique(self.calls.iter().map(|c| &c.name), "call")?;
        unique(self.events.iter().map(|e| &e.name), "event")?;
        for def in &self.types {
            match def.kind {
                Kind::Struct if !def.variants.is_empty() => {
                    bail!("struct {} has variants", def.name)
                }
                Kind::Enum if !def.fields.is_empty() => bail!("enum {} has fields", def.name),
                Kind::Enum if def.variants.len() > 256 => {
                    bail!("enum {} has more variants than a byte indexes", def.name)
                }
                _ => {}
            }
            unique(def.fields.iter().map(|f| &f.name), &def.name)?;
            unique(def.variants.iter().map(|v| &v.name), &def.name)?;
            for field in &def.fields {
                self.check_type(&field.ty)?;
            }
            for variant in &def.variants {
                if variant.fields.is_some() && variant.tuple.is_some() {
                    bail!("{}::{} has fields and a tuple", def.name, variant.name);
                }
                for field in variant.fields.iter().flatten() {
                    self.check_type(&field.ty)?;
                }
                for ty in variant.tuple.iter().flatten() {
                    self.check_type(ty)?;
                }
            }
        }
        self.check_type(&Type::Defined {
            defined: self.message.clone(),
        })?;
        for actor in &self.actors {
            if let Some(state) = &actor.state {
                self.def(&state.ty)?;
            }
            if let Account::Pda(pda) = &actor.account {
                for part in &pda.value {
                    if let SeedPart::Actor(other) = part {
                        self.actor(other)?;
                    }
                }
            }
            self.acyclic(&actor.name, &mut Vec::new())?;
        }
        for call in &self.calls {
            self.leaf(&call.message)?;
            self.actor(&call.to)?;
            if !call.actors.contains(&call.to) {
                bail!(
                    "call {} does not declare the actor it is sent to",
                    call.name
                );
            }
            for actor in &call.actors {
                self.actor(actor)?;
            }
            unique(call.actors.iter(), &format!("call {}'s actors", call.name))?;
            for input in &call.inputs {
                self.check_type(&input.ty)?;
            }
            self.inputs(call)?;
        }
        for internal in &self.internal {
            self.variant_at(&internal.message)?;
        }
        for event in &self.events {
            let def = self.def(&event.name)?;
            if def.kind != Kind::Struct {
                bail!("event {} is not a struct", event.name);
            }
            let stated = hex::decode(&event.selector)
                .map_err(|_| Error::new(format!("event {}'s selector is not hex", event.name)))?;
            if stated != self.selector(&event.name)? {
                bail!("event {}'s selector is not its formula's", event.name);
            }
        }
        Ok(())
    }

    /// That no actor's address derives, through others, from itself.
    fn acyclic(&self, name: &str, path: &mut Vec<String>) -> Result<(), Error> {
        if path.iter().any(|seen| seen == name) {
            bail!("actor {name} derives from itself");
        }
        path.push(name.to_owned());
        if let Account::Pda(pda) = &self.actor(name)?.account {
            for part in &pda.value {
                if let SeedPart::Actor(other) = part {
                    self.acyclic(other, path)?;
                }
            }
        }
        path.pop();
        Ok(())
    }

    fn check_type(&self, ty: &Type) -> Result<(), Error> {
        match ty {
            Type::Named(name) => {
                if !matches!(
                    name.as_str(),
                    "u8" | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "bool"
                        | "string"
                        | "account_id"
                ) {
                    bail!("no type {name}");
                }
                Ok(())
            }
            // An option's absence is `null`, so `Some(None)` would read back
            // as `None`: one option cannot hold another.
            Type::Option { option } if matches!(option.as_ref(), Type::Option { .. }) => {
                bail!("{ty} nests an option, which JSON cannot tell from its absence")
            }
            Type::Array { array: (inner, _) }
            | Type::Vec { vec: inner }
            | Type::Option { option: inner } => self.check_type(inner),
            Type::Defined { defined } => self.def(defined).map(|_| ()),
        }
    }

    /// The type definition named `name`.
    ///
    /// # Errors
    ///
    /// When the IDL defines no such type.
    pub fn def(&self, name: &str) -> Result<&TypeDef, Error> {
        self.types
            .iter()
            .find(|def| def.name == name)
            .ok_or_else(|| Error::new(format!("no type {name}")))
    }

    /// The actor named `name`.
    ///
    /// # Errors
    ///
    /// When the IDL declares no such actor.
    pub fn actor(&self, name: &str) -> Result<&Actor, Error> {
        self.actors
            .iter()
            .find(|actor| actor.name == name)
            .ok_or_else(|| Error::new(format!("no actor {name}")))
    }

    /// The call named `name`.
    ///
    /// # Errors
    ///
    /// When the IDL declares no such call.
    pub fn call_decl(&self, name: &str) -> Result<&Call, Error> {
        self.calls
            .iter()
            .find(|call| call.name == name)
            .ok_or_else(|| Error::new(format!("no call {name}")))
    }

    /// The variant a message path ends at.
    fn variant_at(&self, path: &[String]) -> Result<&Variant, Error> {
        let mut def = self.def(&self.message)?;
        for (depth, segment) in path.iter().enumerate() {
            if def.kind != Kind::Enum {
                bail!(
                    "{} is not an enum, so {segment} is no variant of it",
                    def.name
                );
            }
            let variant = def
                .variants
                .iter()
                .find(|variant| &variant.name == segment)
                .ok_or_else(|| Error::new(format!("{} has no variant {segment}", def.name)))?;
            if depth + 1 == path.len() {
                return Ok(variant);
            }
            def = match variant.tuple.as_deref() {
                Some([Type::Defined { defined }]) => self.def(defined)?,
                _ => bail!(
                    "{}::{segment} does not wrap one defined type, so the path cannot go on",
                    def.name
                ),
            };
        }
        bail!("an empty message path")
    }

    /// A call's own variant, which must not be a tuple: its fields are the
    /// call's inputs by name.
    fn leaf(&self, path: &[String]) -> Result<&Variant, Error> {
        let variant = self.variant_at(path)?;
        if variant.tuple.is_some() {
            bail!(
                "a call's variant {} is a tuple, so it has no named inputs",
                path.join("::")
            );
        }
        Ok(variant)
    }

    /// Every input a call is given, by name: its variant's fields, its own
    /// `inputs`, and the inputs naming the accounts and programs of the actors
    /// it declares.
    ///
    /// # Errors
    ///
    /// When two of them share a name with different types, or an actor's PDA
    /// names an input the call does not have.
    pub fn inputs(&self, call: &Call) -> Result<Vec<(String, Type)>, Error> {
        let mut inputs: Vec<(String, Type)> = Vec::new();
        let account_id = Type::Named("account_id".to_owned());
        for field in self.leaf(&call.message)?.fields.iter().flatten() {
            add_input(&mut inputs, call, &field.name, &field.ty)?;
        }
        for field in call.inputs.iter().filter(|field| field.from.is_none()) {
            add_input(&mut inputs, call, &field.name, &field.ty)?;
        }
        let read = call
            .inputs
            .iter()
            .filter_map(|field| field.from.as_deref().map(|from| (field, from)));
        for (field, from) in read {
            if inputs.iter().any(|(name, _)| name == &field.name) {
                bail!(
                    "call {}'s input {} is both given and read",
                    call.name,
                    field.name
                );
            }
            if self.path_type(&inputs, from)? != field.ty {
                bail!(
                    "call {}'s input {} is not the type of {from}",
                    call.name,
                    field.name
                );
            }
        }
        let derived = self.derivation(call)?;
        for name in &derived {
            let actor = self.actor(name)?;
            if let Account::Input(input) = &actor.account {
                add_input(&mut inputs, call, input, &account_id)?;
            }
            if let Some(program) = &actor.program {
                add_input(&mut inputs, call, program, &account_id)?;
            }
        }
        for name in &derived {
            if let Account::Pda(pda) = &self.actor(name)?.account {
                for part in &pda.value {
                    if let SeedPart::Input(input) = part {
                        let read = call.inputs.iter().any(|field| &field.name == input);
                        if !read && !inputs.iter().any(|(known, _)| known == input) {
                            bail!(
                                "call {}'s actor {name} derives from {input}, which the call does not take",
                                call.name
                            );
                        }
                    }
                }
            }
        }
        Ok(inputs)
    }

    /// The type at `path` -- an input, then fields of the structs it holds.
    fn path_type(&self, inputs: &[(String, Type)], path: &str) -> Result<Type, Error> {
        let mut segments = path.split('.');
        let first = segments.next().unwrap_or_default();
        let mut ty = inputs
            .iter()
            .find(|(name, _)| name == first)
            .map(|(_, ty)| ty.clone())
            .ok_or_else(|| Error::new(format!("{path} starts at no input")))?;
        for segment in segments {
            let Type::Defined { defined } = &ty else {
                bail!("{path}: {ty} has no field {segment}");
            };
            let def = self.def(defined)?;
            ty = def
                .fields
                .iter()
                .find(|field| field.name == segment)
                .filter(|_| def.kind == Kind::Struct)
                .map(|field| field.ty.clone())
                .ok_or_else(|| Error::new(format!("{path}: {defined} has no field {segment}")))?;
        }
        Ok(ty)
    }

    /// The actors a call declares, and every actor their addresses derive
    /// from, which it need not declare: a price account's address derives from
    /// its feed's, whether or not the call touches the feed.
    fn derivation(&self, call: &Call) -> Result<Vec<String>, Error> {
        let mut derived = call.actors.clone();
        let mut next = 0;
        while let Some(name) = derived.get(next).cloned() {
            next += 1;
            if let Account::Pda(pda) = &self.actor(&name)?.account {
                for part in &pda.value {
                    if let SeedPart::Actor(other) = part {
                        if !derived.contains(other) {
                            derived.push(other.clone());
                        }
                    }
                }
            }
        }
        Ok(derived)
    }

    /// The selector of the event named `name`, by the IDL's formula.
    ///
    /// # Errors
    ///
    /// When the IDL states no formula, or one other than
    /// `sha256("<namespace>" || name)[0..8]`.
    pub fn selector(&self, name: &str) -> Result<[u8; 8], Error> {
        let formula = self
            .event_selector
            .as_deref()
            .ok_or_else(|| Error::new("events, and no event_selector formula"))?;
        let namespace = formula
            .strip_prefix("sha256(\"")
            .and_then(|rest| rest.strip_suffix("\" || name)[0..8]"))
            .ok_or_else(|| {
                Error::new(format!(
                    "event_selector {formula:?} is not one this computes"
                ))
            })?;
        let digest = Sha256::digest(format!("{namespace}{name}").as_bytes());
        let mut selector = [0; 8];
        selector.copy_from_slice(&digest[..8]);
        Ok(selector)
    }

    /// Builds the call named `name` to the program `program` from `inputs`.
    ///
    /// # Errors
    ///
    /// When there is no such call, an input is missing, unknown, or not a value
    /// of its type.
    ///
    /// # Panics
    ///
    /// Only on a broken invariant: it looks up inputs and actors only after
    /// checking each is given, and the IDL was checked when it was parsed.
    pub fn call(
        &self,
        name: &str,
        program: &AccountId,
        inputs: &Map<String, Value>,
    ) -> Result<Built, Error> {
        let call = self.call_decl(name)?;
        let types = self.inputs(call)?;
        for given in inputs.keys() {
            if !types.iter().any(|(name, _)| name == given) {
                bail!("call {name} takes no input {given}");
            }
        }
        for (input, _) in &types {
            if !inputs.contains_key(input) {
                bail!("call {name} needs input {input}");
            }
        }
        // From here every name is one `inputs()` returned and the loops above
        // found given, and every actor one `check()` resolved, so the lookups
        // below cannot miss.
        let given = |input: &str| inputs.get(input).expect("checked: every input is given");
        let mut read = Vec::new();
        for field in &call.inputs {
            if let Some(from) = &field.from {
                let mut segments = from.split('.');
                let mut value = given(segments.next().unwrap_or_default());
                for segment in segments {
                    value = value.get(segment).ok_or_else(|| {
                        Error::new(format!("call {name}'s {from} has no {segment}"))
                    })?;
                }
                read.push((field, value));
            }
        }
        let mut by_name: Typed<'_> = types
            .iter()
            .map(|(name, ty)| (name.as_str(), (ty, given(name))))
            .collect();
        for (field, value) in read {
            by_name.insert(field.name.as_str(), (&field.ty, value));
        }

        let leaf = self.leaf(&call.message)?;
        let mut value = match &leaf.fields {
            None => Value::String(leaf.name.clone()),
            Some(fields) => {
                let mut object = Map::new();
                for field in fields {
                    object.insert(field.name.clone(), given(&field.name).clone());
                }
                let mut wrapped = Map::new();
                wrapped.insert(leaf.name.clone(), Value::Object(object));
                Value::Object(wrapped)
            }
        };
        for segment in call.message.iter().rev().skip(1) {
            let mut wrapped = Map::new();
            wrapped.insert(segment.clone(), Value::Array(vec![value]));
            value = Value::Object(wrapped);
        }
        let message = self.encode(
            &Type::Defined {
                defined: self.message.clone(),
            },
            &value,
        )?;

        let mut resolved: BTreeMap<String, ActorId> = BTreeMap::new();
        for actor in &self.derivation(call)? {
            self.resolve(actor, program, &by_name, &mut resolved, 0)?;
        }
        let id = |actor: &String| *resolved.get(actor).expect("checked: every actor resolves");
        let actors = call.actors.iter().map(id).collect();
        let signers = call
            .actors
            .iter()
            .filter(|actor| self.actor(actor).is_ok_and(|actor| actor.signs))
            .map(|actor| id(actor).account)
            .collect();
        Ok(Built {
            to: id(&call.to),
            actors,
            message,
            signers,
        })
    }

    fn resolve(
        &self,
        name: &str,
        program: &AccountId,
        typed: &Typed<'_>,
        resolved: &mut BTreeMap<String, ActorId>,
        depth: usize,
    ) -> Result<ActorId, Error> {
        if let Some(id) = resolved.get(name) {
            return Ok(*id);
        }
        if depth > self.actors.len() {
            bail!("actor {name} derives from itself");
        }
        let actor = self.actor(name)?;
        let program = match &actor.program {
            Some(input) => account_id(input_of(typed, input).1)?,
            None => *program,
        };
        let account = match &actor.account {
            Account::Input(input) => account_id(input_of(typed, input).1)?,
            Account::Pda(pda) => {
                let mut value = Vec::new();
                for part in &pda.value {
                    match part {
                        SeedPart::Input(input) => {
                            let (ty, input) = input_of(typed, input);
                            value.extend(self.encode(ty, input)?);
                        }
                        SeedPart::Actor(other) => value.extend(
                            self.resolve(other, &program, typed, resolved, depth + 1)?
                                .account,
                        ),
                    }
                }
                pda_address(&program, &pda_seed(pda.name.as_bytes(), &value))
            }
        };
        let id = ActorId { account, program };
        resolved.insert(name.to_owned(), id);
        Ok(id)
    }

    /// `value`, borsh-encoded as `ty`.
    ///
    /// A byte array takes hex of exactly its length, or text no longer than it,
    /// right-padded with zeros; a byte vector takes hex. Integers take numbers
    /// or decimal strings, an `account_id` base58 or hex, and a vector of
    /// anything else a JSON array or a comma-separated string. A struct is an
    /// object with exactly its fields; an enum variant is its name, or an
    /// object from its name to its fields (an object) or its tuple (an array).
    ///
    /// # Errors
    ///
    /// When `value` is not a value of `ty`.
    pub fn encode(&self, ty: &Type, value: &Value) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        self.encode_into(ty, value, &mut out)?;
        Ok(out)
    }

    fn encode_into(&self, ty: &Type, value: &Value, out: &mut Vec<u8>) -> Result<(), Error> {
        match ty {
            Type::Named(name) => encode_named(name, value, out),
            Type::Array { array: (inner, n) } => {
                if inner.is_u8() {
                    out.extend(fixed_bytes(value, *n)?);
                    return Ok(());
                }
                let items = items(value)?;
                if items.len() != *n {
                    bail!("{} items for a [{inner}; {n}]", items.len());
                }
                for item in &items {
                    self.encode_into(inner, item, out)?;
                }
                Ok(())
            }
            Type::Vec { vec: inner } => {
                if inner.is_u8() {
                    let bytes = byte_vec(value)?;
                    out.extend(length(bytes.len())?);
                    out.extend(bytes);
                    return Ok(());
                }
                let items = items(value)?;
                out.extend(length(items.len())?);
                for item in &items {
                    self.encode_into(inner, item, out)?;
                }
                Ok(())
            }
            Type::Option { option: inner } => {
                if value.is_null() {
                    out.push(0);
                } else {
                    out.push(1);
                    self.encode_into(inner, value, out)?;
                }
                Ok(())
            }
            Type::Defined { defined } => {
                let def = self.def(defined)?;
                match def.kind {
                    Kind::Struct => self.encode_fields(&def.name, &def.fields, value, out),
                    Kind::Enum => self.encode_variant(def, value, out),
                }
            }
        }
    }

    fn encode_fields(
        &self,
        owner: &str,
        fields: &[Field],
        value: &Value,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let Value::Object(object) = value else {
            bail!("{owner} takes an object of its fields");
        };
        for key in object.keys() {
            if !fields.iter().any(|field| &field.name == key) {
                bail!("{owner} has no field {key}");
            }
        }
        for field in fields {
            let value = object
                .get(&field.name)
                .ok_or_else(|| Error::new(format!("{owner} needs {}", field.name)))?;
            self.encode_into(&field.ty, value, out)
                .map_err(|error| Error::new(format!("{owner}.{}: {error}", field.name)))?;
        }
        Ok(())
    }

    fn encode_variant(&self, def: &TypeDef, value: &Value, out: &mut Vec<u8>) -> Result<(), Error> {
        let (name, payload) = match value {
            Value::String(name) => (name, None),
            Value::Object(object) if object.len() == 1 => {
                let (name, payload) = object.iter().next().expect("one entry");
                (name, Some(payload))
            }
            _ => bail!(
                "{} takes a variant's name, or an object of one variant",
                def.name
            ),
        };
        let (index, variant) = def
            .variants
            .iter()
            .enumerate()
            .find(|(_, variant)| &variant.name == name)
            .ok_or_else(|| Error::new(format!("{} has no variant {name}", def.name)))?;
        out.push(u8::try_from(index).expect("checked: at most 256 variants"));
        let owner = format!("{}::{name}", def.name);
        match (&variant.fields, &variant.tuple, payload) {
            (None, None, None | Some(Value::Null)) => Ok(()),
            (Some(fields), None, Some(payload)) => self.encode_fields(&owner, fields, payload, out),
            (None, Some(types), Some(Value::Array(items))) if items.len() == types.len() => {
                for (ty, item) in types.iter().zip(items) {
                    self.encode_into(ty, item, out)?;
                }
                Ok(())
            }
            _ => bail!("{owner} is not that shape"),
        }
    }

    /// `bytes`, decoded as `ty`, all of them.
    ///
    /// The output is what [`Idl::encode`] takes: byte strings as hex, account
    /// ids as base58, integers wider than 32 bits as decimal strings.
    ///
    /// # Errors
    ///
    /// When `bytes` is not exactly one value of `ty`.
    pub fn decode(&self, ty: &Type, bytes: &[u8]) -> Result<Value, Error> {
        let mut rest = bytes;
        let value = self.decode_from(ty, &mut rest)?;
        if !rest.is_empty() {
            bail!("{} bytes left over after a {ty}", rest.len());
        }
        Ok(value)
    }

    fn decode_from(&self, ty: &Type, bytes: &mut &[u8]) -> Result<Value, Error> {
        match ty {
            Type::Named(name) => decode_named(name, bytes),
            Type::Array { array: (inner, n) } => {
                if inner.is_u8() {
                    return Ok(Value::String(hex::encode(take(bytes, *n)?)));
                }
                (0..*n)
                    .map(|_| self.decode_from(inner, bytes))
                    .collect::<Result<_, _>>()
                    .map(Value::Array)
            }
            Type::Vec { vec: inner } => {
                let len = u32::from_le_bytes(take(bytes, 4)?.try_into().expect("four bytes"));
                let len = usize::try_from(len).map_err(|_| Error::new("a length past usize"))?;
                if inner.is_u8() {
                    return Ok(Value::String(hex::encode(take(bytes, len)?)));
                }
                (0..len)
                    .map(|_| self.decode_from(inner, bytes))
                    .collect::<Result<_, _>>()
                    .map(Value::Array)
            }
            Type::Option { option: inner } => match take(bytes, 1)?[0] {
                0 => Ok(Value::Null),
                1 => self.decode_from(inner, bytes),
                tag => bail!("option tag {tag}"),
            },
            Type::Defined { defined } => {
                let def = self.def(defined)?;
                match def.kind {
                    Kind::Struct => self.decode_fields(&def.fields, bytes),
                    Kind::Enum => {
                        let index = take(bytes, 1)?[0];
                        let variant = def.variants.get(usize::from(index)).ok_or_else(|| {
                            Error::new(format!("{} has no variant {index}", def.name))
                        })?;
                        let payload = match (&variant.fields, &variant.tuple) {
                            (None, None) => return Ok(Value::String(variant.name.clone())),
                            (Some(fields), _) => self.decode_fields(fields, bytes)?,
                            (None, Some(types)) => Value::Array(
                                types
                                    .iter()
                                    .map(|ty| self.decode_from(ty, bytes))
                                    .collect::<Result<_, _>>()?,
                            ),
                        };
                        let mut object = Map::new();
                        object.insert(variant.name.clone(), payload);
                        Ok(Value::Object(object))
                    }
                }
            }
        }
    }

    fn decode_fields(&self, fields: &[Field], bytes: &mut &[u8]) -> Result<Value, Error> {
        let mut object = Map::new();
        for field in fields {
            object.insert(field.name.clone(), self.decode_from(&field.ty, bytes)?);
        }
        Ok(Value::Object(object))
    }

    /// An event's name and data, from its selector and bytes.
    ///
    /// # Errors
    ///
    /// When no event has the selector, or the data is not its type.
    pub fn decode_event(&self, selector: &[u8], data: &[u8]) -> Result<(&str, Value), Error> {
        let selector = hex::encode(selector);
        let event = self
            .events
            .iter()
            .find(|event| event.selector == selector)
            .ok_or_else(|| Error::new(format!("no event with selector {selector}")))?;
        let value = self.decode(
            &Type::Defined {
                defined: event.name.clone(),
            },
            data,
        )?;
        Ok((&event.name, value))
    }
}

/// An input `inputs()` named for an actor in the call's derivation, which
/// `call()` checked was given before resolving any actor.
fn input_of<'a>(typed: &Typed<'a>, input: &str) -> (&'a Type, &'a Value) {
    *typed
        .get(input)
        .expect("checked: every input an actor derives from is given")
}

fn add_input(
    inputs: &mut Vec<(String, Type)>,
    call: &Call,
    name: &str,
    ty: &Type,
) -> Result<(), Error> {
    match inputs.iter().find(|(known, _)| known == name) {
        Some((_, known)) if known != ty => bail!("call {}'s input {name} is two types", call.name),
        Some(_) => Ok(()),
        None => {
            inputs.push((name.to_owned(), ty.clone()));
            Ok(())
        }
    }
}

fn unique<'a>(names: impl Iterator<Item = &'a String>, what: &str) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for name in names {
        if !seen.insert(name) {
            bail!("two {what} entries named {name}");
        }
    }
    Ok(())
}

/// [`SEED_FORMULA`].
///
/// # Panics
///
/// If `name` is longer than a `u32` counts, which no seed name is.
#[must_use]
pub fn pda_seed(name: &[u8], value: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(
        u32::try_from(name.len())
            .expect("a seed name is short")
            .to_le_bytes(),
    );
    hasher.update(name);
    hasher.update(value);
    hasher.finalize().into()
}

/// [`ADDRESS_FORMULA`].
#[must_use]
pub fn pda_address(program: &AccountId, seed: &[u8; 32]) -> AccountId {
    let mut hasher = Sha256::new();
    hasher.update(PDA_PREFIX);
    hasher.update(program);
    hasher.update(seed);
    hasher.finalize().into()
}

/// An account id, from base58 or 64 hex digits.
///
/// # Errors
///
/// When `value` is neither.
pub fn account_id(value: &Value) -> Result<AccountId, Error> {
    let Value::String(text) = value else {
        bail!("an account id is a string, base58 or hex");
    };
    let text = text.strip_prefix("0x").unwrap_or(text);
    let bytes = if text.len() == 64 {
        hex::decode(text).ok()
    } else {
        None
    }
    .or_else(|| bs58::decode(text).into_vec().ok())
    .ok_or_else(|| Error::new(format!("{text:?} is neither base58 nor hex")))?;
    bytes
        .try_into()
        .map_err(|_| Error::new(format!("{text:?} is not 32 bytes")))
}

fn length(len: usize) -> Result<[u8; 4], Error> {
    u32::try_from(len)
        .map(u32::to_le_bytes)
        .map_err(|_| Error::new("longer than a u32 length"))
}

fn items(value: &Value) -> Result<Vec<Value>, Error> {
    match value {
        Value::Array(items) => Ok(items.clone()),
        Value::String(text) if text.is_empty() => Ok(Vec::new()),
        Value::String(text) => Ok(text
            .split(',')
            .map(|item| Value::String(item.trim().to_owned()))
            .collect()),
        _ => bail!("a list is an array or a comma-separated string"),
    }
}

fn byte_list(items: &[Value]) -> Result<Vec<u8>, Error> {
    items
        .iter()
        .map(|item| {
            item.as_u64()
                .and_then(|byte| u8::try_from(byte).ok())
                .ok_or_else(|| Error::new("a byte is a number to 255"))
        })
        .collect()
}

fn fixed_bytes(value: &Value, n: usize) -> Result<Vec<u8>, Error> {
    match value {
        Value::Array(items) if items.len() == n => byte_list(items),
        Value::String(text) => {
            let digits = text.strip_prefix("0x").unwrap_or(text);
            if digits.len() == 2 * n {
                if let Ok(bytes) = hex::decode(digits) {
                    return Ok(bytes);
                }
            }
            if text.len() > n {
                bail!("{text:?} is neither {n} bytes of hex nor text of at most {n} bytes");
            }
            let mut bytes = text.as_bytes().to_vec();
            bytes.resize(n, 0);
            Ok(bytes)
        }
        _ => bail!("{n} bytes are hex, text, or an array of {n} numbers"),
    }
}

fn byte_vec(value: &Value) -> Result<Vec<u8>, Error> {
    match value {
        Value::Array(items) => byte_list(items),
        Value::String(text) => hex::decode(text.strip_prefix("0x").unwrap_or(text))
            .map_err(|_| Error::new(format!("{text:?} is not hex"))),
        _ => bail!("bytes are hex or an array of numbers"),
    }
}

fn integer(value: &Value) -> Result<String, Error> {
    match value {
        Value::Number(number) => Ok(number.to_string()),
        Value::String(text) => Ok(text.trim().to_owned()),
        _ => bail!("an integer is a number or a decimal string"),
    }
}

fn encode_named(name: &str, value: &Value, out: &mut Vec<u8>) -> Result<(), Error> {
    macro_rules! int {
        ($t:ty) => {{
            let text = integer(value)?;
            let parsed: $t = text
                .parse()
                .map_err(|_| Error::new(format!("{text:?} is not a {}", name)))?;
            out.extend(parsed.to_le_bytes());
        }};
    }
    match name {
        "u8" => int!(u8),
        "u16" => int!(u16),
        "u32" => int!(u32),
        "u64" => int!(u64),
        "u128" => int!(u128),
        "i8" => int!(i8),
        "i16" => int!(i16),
        "i32" => int!(i32),
        "i64" => int!(i64),
        "i128" => int!(i128),
        "bool" => out.push(match value {
            Value::Bool(flag) => u8::from(*flag),
            Value::String(text) if text == "true" => 1,
            Value::String(text) if text == "false" => 0,
            _ => bail!("a bool is true or false"),
        }),
        "string" => {
            let Value::String(text) = value else {
                bail!("a string is a string");
            };
            out.extend(length(text.len())?);
            out.extend(text.as_bytes());
        }
        "account_id" => out.extend(account_id(value)?),
        _ => bail!("no type {name}"),
    }
    Ok(())
}

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8], Error> {
    if bytes.len() < n {
        bail!("{n} bytes wanted, {} left", bytes.len());
    }
    let (head, rest) = bytes.split_at(n);
    *bytes = rest;
    Ok(head)
}

fn decode_named(name: &str, bytes: &mut &[u8]) -> Result<Value, Error> {
    // Wider than 32 bits, an integer is a decimal string: a JSON reader that
    // holds numbers as doubles would round it.
    macro_rules! int {
        ($t:ty) => {{
            let raw = take(bytes, core::mem::size_of::<$t>())?;
            <$t>::from_le_bytes(raw.try_into().expect("its size"))
        }};
    }
    Ok(match name {
        "u8" => Value::from(int!(u8)),
        "u16" => Value::from(int!(u16)),
        "u32" => Value::from(int!(u32)),
        "u64" => Value::String(int!(u64).to_string()),
        "u128" => Value::String(int!(u128).to_string()),
        "i8" => Value::from(int!(i8)),
        "i16" => Value::from(int!(i16)),
        "i32" => Value::from(int!(i32)),
        "i64" => Value::String(int!(i64).to_string()),
        "i128" => Value::String(int!(i128).to_string()),
        "bool" => match take(bytes, 1)?[0] {
            0 => Value::Bool(false),
            1 => Value::Bool(true),
            other => bail!("bool byte {other}"),
        },
        "string" => {
            let len = u32::from_le_bytes(take(bytes, 4)?.try_into().expect("four bytes"));
            let len = usize::try_from(len).map_err(|_| Error::new("a length past usize"))?;
            let text = std::str::from_utf8(take(bytes, len)?)
                .map_err(|_| Error::new("a string that is not UTF-8"))?;
            Value::String(text.to_owned())
        }
        "account_id" => Value::String(bs58::encode(take(bytes, 32)?).into_string()),
        _ => bail!("no type {name}"),
    })
}

#[cfg(test)]
mod tests;
