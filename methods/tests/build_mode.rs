//! The guests in this build were compiled in a container, and not on this host.
//!
//! A program's id *is* its guest image id, and outside a container that id depends on
//! the absolute path this repository sits at — so a host build produces ids that are
//! nobody else's, for a program whose accounts are PDAs derived from them. `[M3-08:02]`
//! has the measurements.
//!
//! `KANON_GUEST_BUILD=host` is a supported escape for architectures the builder image
//! cannot serve, and it warns. This exists because a warning is the wrong instrument: it
//! is lost in a CI log, and what it is announcing is that the ids in this build are not
//! the ones the ADR records.
//!
//! Runs no guest, so it costs nothing to keep.

/// The one case that actually costs something: publishing an id that is not a
/// containerised guest's.
///
/// Pinning the ids themselves would fail on every legitimate change to a guest or to
/// anything it links, which is churn for a property that is not what went wrong. This
/// fails only when the build was not containerised, which covers `KANON_GUEST_BUILD=host`
/// and `RISC0_SKIP_BUILD`: the second compiles no guest at all and stubs every ELF to
/// empty, so an id read from one of those belongs to no guest.
#[test]
fn the_guests_were_built_in_a_container() {
    assert_eq!(
        kanon_methods::GUEST_BUILD_MODE,
        "container",
        "these guests were not built in the container: the build reports `{}`. `host` \
         means their image ids depend on the path this checkout sits at, which is what \
         `KANON_GUEST_BUILD=host` buys and is fine for a local build on an architecture \
         the builder image cannot serve. `skipped` means `RISC0_SKIP_BUILD` was set and \
         no guest was compiled at all, so the ELFs behind these ids are empty. Either \
         way, unset it before trusting an id, and never publish one measured this way",
        kanon_methods::GUEST_BUILD_MODE
    );
}

/// Prints the three image ids, so a pin bump can be compared against
/// `TESTNET.md` without deploying anything.
///
/// Ignored because it asserts nothing. It exists to be run by name after a
/// dependency pin moves, when the published program id has to be re-derived: an
/// image id is a hash of the compiled ELF, so a SPEL or LEZ bump changes it and
/// every account in `TESTNET.md` is a PDA of it.
///
/// Both byte orders are printed because a `ProgramId` is `[u32; 8]` and the hex
/// in `TESTNET.md` is a rendering of it; whichever line matches the currently
/// published id is the convention, and the other is there so a mismatch reads as
/// "different id" rather than "maybe I rendered it wrong".
///
/// Only meaningful on a container build. `the_guests_were_built_in_a_container`
/// beside it is what enforces that.
#[test]
#[ignore = "prints rather than asserts; run with --nocapture after a pin bump"]
fn print_the_image_ids() {
    fn render(name: &str, id: [u32; 8]) {
        let le: Vec<u8> = id.iter().flat_map(|word| word.to_le_bytes()).collect();
        let be: Vec<u8> = id.iter().flat_map(|word| word.to_be_bytes()).collect();
        println!("{name:<12} words {id:?}");
        println!("{name:<12} le    {}", hex::encode(&le));
        println!("{name:<12} be    {}", hex::encode(&be));
    }

    render("aggregator", kanon_methods::AGGREGATOR_ID);
    render("pull", kanon_methods::PULL_CONSUMER_ID);
    render("read", kanon_methods::AGGREGATOR_READ_CONSUMER_ID);
}
