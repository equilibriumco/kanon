//! The program's IDL, as SPEL generates it with extension discovery.
//!
//! The IDL is what a client builds a transaction from, so it is where the hook
//! has to be visible: a program that activated both extensions must publish
//! their instructions beside its own, with the accounts and arguments a client
//! needs. Generated the way `spel generate-idl` generates it, over this crate's
//! resolved dependencies, so the discovery tested is SPEL's own.

use std::path::PathBuf;

use serde_json::Value;
use spel_framework_core::dep_walk::resolve_dep_graph;
use spel_framework_core::idl_gen::generate_idl_from_file_with_deps;

/// Tolerates exactly one kind of warning: a skipped file outside this
/// repository. Every other warning fails the test.
///
/// Discovery and generation scan every dependency's sources for
/// `#[account_type]` items, and some third-party files cannot be re-lexed (the
/// generator skips `ark-ff`'s field macros, for one). Those define no account of
/// ours, so skipping them loses nothing. A skipped file *inside* this repository
/// could be the extension, silently not harvested; and a warning that is not a
/// skipped file at all -- `cargo metadata` failing, say -- means discovery ran
/// degraded. Both fail.
///
/// Decided by the repository's own path rather than by where cargo keeps
/// third-party sources, which depends on `CARGO_HOME`.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature SPEL's warning callback takes"
)]
fn strict(warning: String) {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository exists");
    let skipped_elsewhere = warning
        .strip_prefix("skipping ")
        .and_then(|rest| rest.split(':').next())
        .is_some_and(|file| !PathBuf::from(file).starts_with(&repository));
    assert!(skipped_elsewhere, "IDL generation warned: {warning}");
}

/// The sample's IDL as JSON, generated once for every test in this file.
///
/// Once rather than per test, because each generation runs `cargo metadata`, and
/// three at a time queue on cargo's package-cache lock.
fn generated() -> &'static Value {
    static IDL: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    IDL.get_or_init(generate)
}

fn generate() -> Value {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
    let graph = resolve_dep_graph(&src, true, &mut strict);
    assert!(
        graph.metadata_failure.is_none(),
        "dependency resolution degraded: {:?}",
        graph.metadata_failure
    );
    // The scan recurses deeper than a test thread's default stack; the CLI runs
    // it on the main thread's 8 MB, and so does this.
    let idl = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || generate_idl_from_file_with_deps(&src, &graph.transitive_dirs, &mut strict))
        .expect("spawns")
        .join()
        .expect("no panic")
        .expect("the IDL generates");
    serde_json::to_value(&idl).expect("the IDL serialises")
}

fn committed(path: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    serde_json::from_str(&std::fs::read_to_string(&path).expect("committed")).expect("JSON")
}

fn instruction<'a>(idl: &'a Value, name: &str) -> &'a Value {
    idl["instructions"]
        .as_array()
        .expect("an instructions array")
        .iter()
        .find(|ix| ix["name"] == name)
        .unwrap_or_else(|| panic!("{name} is not in the IDL"))
}

#[test]
fn the_program_publishes_its_own_instructions_and_both_extensions() {
    let idl = generated();
    let names: Vec<&str> = idl["instructions"]
        .as_array()
        .expect("an instructions array")
        .iter()
        .map(|ix| ix["name"].as_str().expect("a name"))
        .collect();
    assert_eq!(
        names,
        [
            "record_pulled_price",
            "record_pushed_price",
            "kanon_pull_establish_authority",
            "kanon_pull_nominate_authority",
            "kanon_pull_accept_authority",
            "kanon_pull_register_feed",
            "kanon_pull_rotate_signers",
            "kanon_pull_deregister_feed",
            "kanon_push_establish_authority",
            "kanon_push_nominate_authority",
            "kanon_push_accept_authority",
            "kanon_push_register_source",
            "kanon_push_update_aggregator",
            "kanon_push_deregister_source",
        ],
        "the program's two, then each extension's six, in marker order"
    );
}

#[test]
fn each_extension_instruction_is_the_reference_consumers_instruction_under_a_prefix() {
    // The extensions wrap the reference consumers' libraries, so each merged
    // instruction must take exactly the accounts and arguments of the consumer
    // instruction it stands in for: the same constraints, the same seeds, the
    // same argument order. A client written against reference consumer B's IDL
    // then drives a hooked program unchanged but for the name, and a wrapper that
    // dropped an argument or a constraint fails here rather than on chain.
    let idl = generated();
    let pull = committed("reference-consumers/pull/pull-consumer-idl.json");
    let push = committed("reference-consumers/aggregator-read/aggregator-read-consumer-idl.json");

    for (ours, consumer, theirs) in [
        (
            "kanon_pull_establish_authority",
            &pull,
            "establish_authority",
        ),
        ("kanon_pull_nominate_authority", &pull, "nominate_authority"),
        ("kanon_pull_accept_authority", &pull, "accept_authority"),
        ("kanon_pull_register_feed", &pull, "register_feed_trust"),
        ("kanon_pull_rotate_signers", &pull, "rotate_signers"),
        ("kanon_pull_deregister_feed", &pull, "deregister_feed_trust"),
        (
            "kanon_push_establish_authority",
            &push,
            "establish_authority",
        ),
        ("kanon_push_nominate_authority", &push, "nominate_authority"),
        ("kanon_push_accept_authority", &push, "accept_authority"),
        ("kanon_push_register_source", &push, "register_price_source"),
        ("kanon_push_update_aggregator", &push, "update_aggregator"),
        (
            "kanon_push_deregister_source",
            &push,
            "deregister_price_source",
        ),
    ] {
        let a = instruction(&idl, ours);
        let b = instruction(consumer, theirs);
        assert_eq!(a["accounts"], b["accounts"], "{ours} vs {theirs}: accounts");
        assert_eq!(a["args"], b["args"], "{ours} vs {theirs}: args");
    }
}

#[test]
fn the_accounts_a_program_declares_itself_derive_where_the_extensions_write() {
    // The two accounts the program's own instructions read, declared by the
    // program, must carry the seeds the extensions' registrations write under.
    // Declared with a different constant, the program would read an address
    // nothing ever registers, and every call would answer "not registered".
    let idl = generated();
    let seeds = |ix: &str, account: &str| -> Value {
        instruction(&idl, ix)["accounts"]
            .as_array()
            .expect("accounts")
            .iter()
            .find(|a| a["name"] == account)
            .unwrap_or_else(|| panic!("{ix} has no {account}"))["pda"]["seeds"]
            .clone()
    };
    assert_eq!(
        seeds("record_pulled_price", "trust"),
        seeds("kanon_pull_register_feed", "trust")
    );
    assert_eq!(
        seeds("record_pushed_price", "source"),
        seeds("kanon_push_register_source", "source")
    );
}
