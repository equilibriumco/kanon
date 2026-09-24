//! The committed IDL is what the guest source currently says.
//!
//! The artefact under `kanon-idl/` is a cache of a surface defined elsewhere, so
//! the only thing that keeps it true is regenerating it and comparing. A changed
//! instruction with a stale artefact would ship an SDK and a CLI built against a
//! surface the program no longer has, and nothing else in the build would notice.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

#[test]
fn the_committed_idl_matches_the_guest_source() {
    let generated = Command::new(env!("CARGO_BIN_EXE_generate-idl"))
        .output()
        .expect("the generator builds and runs");
    assert!(
        generated.status.success(),
        "the generator failed: {}",
        String::from_utf8_lossy(&generated.stderr)
    );

    let committed_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("kanon-idl")
        .join("aggregator-idl.json");
    let committed = std::fs::read_to_string(&committed_path).expect("the artefact is committed");

    let generated = String::from_utf8(generated.stdout).expect("the IDL is UTF-8");

    assert_eq!(
        generated.trim(),
        committed.trim(),
        "`kanon-idl/aggregator-idl.json` is stale. Regenerate it:\n    \
         cargo run -p aggregator-program --bin generate-idl > kanon-idl/aggregator-idl.json"
    );
}

/// The committed artefact, parsed.
fn committed_idl() -> serde_json::Value {
    let committed_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("kanon-idl")
        .join("aggregator-idl.json");
    serde_json::from_str(&std::fs::read_to_string(committed_path).expect("committed"))
        .expect("the IDL is JSON")
}

/// The `submit_price` accounts the committed artefact declares, by name.
fn submit_price_accounts() -> serde_json::Value {
    committed_idl()["instructions"]
        .as_array()
        .expect("an instructions array")
        .iter()
        .find(|ix| ix["name"] == "submit_price")
        .expect("submit_price is in the IDL")["accounts"]
        .clone()
}

#[test]
fn only_a_submission_may_write_a_price() {
    // R1: a price read is read-only and never modifies adaptor state.
    //
    // In push mode a read is an account read -- a consumer decodes the canonical
    // account and sends no transaction to this program at all, so there is no
    // instruction to make read-only. What can be asserted is the converse, and
    // the IDL is where it is legible to a caller rather than only true: of the ten
    // instructions, exactly one declares a price account it may write.
    //
    // `register_feed` is the case that makes this worth a test rather than a
    // glance. It *does* take the price account -- it reads the pair a feed id has
    // already published, so a re-registration cannot repoint the id at another
    // pair (ADR 33) -- and it takes it read-only. An instruction that acquired a
    // writable price account for a read would be invisible in every test that
    // checks what a body returns, because a post-state that happens to equal its
    // pre-state passes them all. It is visible here.
    let idl = committed_idl();
    let instructions = idl["instructions"].as_array().expect("an array");

    // Sets rather than vectors: the answer is about *which* instructions, not the
    // order the IDL happens to list them in, and a second reader arriving would
    // otherwise make this test depend on where it sits in the file.
    //
    // Matched on the account's name, which is a convention rather than a type --
    // the IDL carries no account types, so an instruction taking a price account
    // under another parameter name would not be seen here. All ten call it
    // `price_account`; `the_committed_idl_matches_the_guest_source` is what keeps
    // this reading the real surface, and a rename would show up there as a diff.
    let mut writers = BTreeSet::new();
    let mut readers = BTreeSet::new();
    for ix in instructions {
        let name = ix["name"].as_str().expect("a name");
        for account in ix["accounts"].as_array().expect("accounts") {
            if account["name"] == "price_account" {
                if account["writable"] == serde_json::Value::Bool(true) {
                    writers.insert(name);
                } else {
                    readers.insert(name);
                }
            }
        }
    }

    assert_eq!(
        writers,
        BTreeSet::from(["submit_price"]),
        "exactly one instruction may write a price, and it is the submission"
    );
    assert_eq!(
        readers,
        BTreeSet::from(["register_feed"]),
        "the only other instruction that sees a price account reads it, for the \
         pair check ADR 33 records"
    );
}

#[test]
fn the_idl_declares_the_seeds_and_writability_the_program_relies_on() {
    // The test above proves the generator and the artefact agree. It cannot
    // prove either says what was intended, and three of these are load-bearing
    // for somebody outside this repository: a relayer derives the price
    // account's address from these seeds, and a caller marks accounts writable
    // from these flags.
    let accounts = submit_price_accounts();

    let feed = &accounts[0];
    assert_eq!(feed["name"], "feed");
    assert_eq!(
        feed["writable"], false,
        "`submit_price` reads the feed and never writes it"
    );

    let price = &accounts[1];
    assert_eq!(price["name"], "price_account");
    assert_eq!(price["writable"], true);
    assert_eq!(
        price["pda"]["seeds"],
        serde_json::json!([
            { "kind": "account", "path": "feed" },
            { "kind": "const", "value": aggregator_program::submit::PRICE_ACCOUNT_SEED },
        ]),
        "one price account per feed, at an address a client has to be able to derive"
    );

    assert_eq!(accounts[2]["name"], "clock");
    assert_eq!(
        accounts[2]["writable"], false,
        "the clock is read, and ADR 13 is the reason it is read from that account"
    );
}

#[test]
fn the_feeds_owner_constraint_is_deliberately_absent_from_the_idl() {
    // Recorded as a test because it is surprising, and because the natural fix
    // for the surprise is wrong. `submit_price` requires the feed account to be
    // owned by this program, and that requirement is enforced in
    // `aggregator_program::submit` rather than by `#[account(owner = ...)]`:
    // SPEL's IDL generator parses `owner` and discards it, so a declarative
    // constraint would be invisible to every generated client while looking, in
    // the source, as though it were published. If a later SPEL starts emitting
    // it, this test fails and the choice is worth revisiting.
    let accounts = submit_price_accounts();
    for account in accounts.as_array().expect("accounts") {
        assert!(
            account.get("owner").is_none(),
            "SPEL began publishing `owner`: move the feed's ownership check back \
             to a constraint and delete this test"
        );
    }
}

#[test]
fn every_address_the_idl_derives_is_the_one_the_program_derives() {
    // Two declarations of every program-derived account, and nothing tying them
    // together until this. The IDL carries each PDA as seeds, from the
    // `#[lez_program]` attributes; `address.rs` derives the same accounts by
    // hand, and `kanon-sdk`, `kanon-cli` and the relayer all call it. A client
    // generated from the IDL -- `spel-cli` is one, and resolves exactly these
    // seeds -- derives from the first; everything in this repository from the
    // second.
    //
    // If they drifted, the IDL-driven CLI would register a feed at one address
    // and `kanon` would read it at another, and both would be internally
    // consistent. Seed *order* matters as much as seed content, because the
    // seeds are hashed in order, so the test derives rather than comparing
    // declarations: `the_idl_declares_the_seeds_and_writability_the_program_relies_on`
    // checks one account's seed list against a constant, which cannot see a
    // reordering or a derivation that uses the constant differently.
    //
    // Measured by hand before it was a test: `spel --dry-run=json` against this
    // IDL resolved `deregister_feed`'s feed and config accounts to the same bytes
    // `kanon_sdk` derives, for BTC on the testnet program.
    use spel_framework::pda::{compute_pda, seed_from_str};

    let program: lee_core::program::ProgramId = [1, 2, 3, 4, 5, 6, 7, 8];
    let mut feed_id = [0_u8; 32];
    feed_id[..3].copy_from_slice(b"BTC");

    // What the program derives, by account name. An account the IDL derives and
    // this map does not know fails the test, so a new PDA cannot arrive
    // unchecked.
    let feed = aggregator_program::feed_account_id(&program, &feed_id);
    let expected = |name: &str| -> Option<[u8; 32]> {
        match name {
            "feed" => Some(*feed.value()),
            "price_account" => Some(*aggregator_program::price_account_id(&program, &feed).value()),
            "config" => Some(*aggregator_program::admin_config_id(&program).value()),
            _ => None,
        }
    };

    let mut checked = 0;
    for ix in committed_idl()["instructions"]
        .as_array()
        .expect("instructions")
    {
        let name = ix["name"].as_str().expect("an instruction name");
        let accounts = ix["accounts"].as_array().expect("accounts");

        // Accounts resolve in declaration order, so a seed naming an earlier
        // account uses the address that account resolved to.
        let mut resolved: std::collections::BTreeMap<String, [u8; 32]> = Default::default();
        for account in accounts {
            let account_name = account["name"].as_str().expect("an account name");
            let Some(seeds) = account["pda"]["seeds"].as_array() else {
                // Not derived here: the caller supplies it. `submit_price` takes
                // the feed account this way -- it has no `feed_id` argument to
                // derive from -- and seeds the price account from it, so an
                // account the caller supplies still has to resolve to the
                // address the caller would supply. That is the registered feed.
                if let Some(address) = expected(account_name) {
                    resolved.insert(account_name.to_owned(), address);
                }
                continue;
            };

            let bytes: Vec<[u8; 32]> = seeds
                .iter()
                .map(|seed| match seed["kind"].as_str() {
                    Some("const") => seed_from_str(seed["value"].as_str().expect("a const seed")),
                    Some("arg") => {
                        assert_eq!(
                            seed["path"], "feed_id",
                            "{name}.{account_name}: an argument seed other than feed_id; \
                             give it a sample value here"
                        );
                        feed_id
                    }
                    Some("account") => {
                        let path = seed["path"].as_str().expect("an account seed path");
                        *resolved.get(path).unwrap_or_else(|| {
                            panic!("{name}.{account_name}: seeded by {path}, which is not resolved yet")
                        })
                    }
                    other => panic!("{name}.{account_name}: unknown seed kind {other:?}"),
                })
                .collect();
            let refs: Vec<&[u8; 32]> = bytes.iter().collect();
            let derived = *compute_pda(&program, &refs).value();

            let wanted = expected(account_name).unwrap_or_else(|| {
                panic!(
                    "{name}.{account_name}: the IDL derives this account and the program \
                     derivation it should match is not in this test"
                )
            });
            assert_eq!(
                derived, wanted,
                "{name}.{account_name}: the IDL's seeds derive a different address from \
                 `address.rs`, so an IDL-generated client and `kanon` would disagree about \
                 which account this is"
            );
            resolved.insert(account_name.to_owned(), derived);
            checked += 1;
        }
    }

    // Sixteen today: `feed` in five instructions, `config` in nine and
    // `price_account` in two. Asserted so that an IDL which stopped declaring its
    // seeds could not pass by checking nothing.
    assert!(
        checked >= 16,
        "only {checked} derived accounts were checked; the IDL has stopped declaring \
         seeds it used to"
    );
}

#[test]
fn the_idl_document_lists_exactly_the_instructions_the_artefact_declares() {
    // `IDL.md` is a deliverable (M4-12), and its `spel` transcript is the one
    // place a reader sees the generated CLI's commands. A transcript nothing
    // checks drifts silently when an instruction is added or renamed, and the
    // first version of it elided most of the list with `...`, so the claim that
    // it listed all ten could not be checked against the document at all.
    // @diogofriggo on #88.
    //
    // Both directions. A documented command the IDL does not declare is a
    // command that does not exist; an IDL instruction the document omits is the
    // elision again. `spel` names a command after its instruction, snake case
    // to kebab case.
    let doc = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("IDL.md"),
    )
    .expect("IDL.md is committed");

    let transcript = doc
        .split("$ spel --idl kanon-idl/aggregator-idl.json -- --help")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .expect("IDL.md carries the `spel --help` transcript");

    // An instruction's command takes flags, and `spel`'s own commands take
    // positional arguments or none, which is what tells the two apart.
    let documented: BTreeSet<String> = transcript
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("  ")?;
            let (name, args) = rest.split_once(char::is_whitespace)?;
            args.trim_start().starts_with("--").then(|| name.to_owned())
        })
        .collect();

    let declared: BTreeSet<String> = committed_idl()["instructions"]
        .as_array()
        .expect("an instructions array")
        .iter()
        .map(|ix| {
            ix["name"]
                .as_str()
                .expect("an instruction has a name")
                .replace('_', "-")
        })
        .collect();

    assert_eq!(
        documented, declared,
        "IDL.md's `spel --help` transcript and kanon-idl/aggregator-idl.json disagree \
         about which instructions exist. Rerun `spel --idl kanon-idl/aggregator-idl.json \
         -- --help` and paste its COMMANDS section"
    );
    // Ten today. Asserted so a transcript that lost its command lines, and an
    // artefact that lost its instructions, cannot agree by both being empty.
    assert_eq!(declared.len(), 10, "{declared:?}");
}
