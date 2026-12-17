//! `kanon program` -- what the deployed program is (M5-01, M5-09).
//!
//! On LEZ a program is a header account in `program_loader`'s state: the
//! image id of the bytecode, recomputed by the loader from the segment chain at
//! deploy or update time and never taken from the caller; the first segment of
//! that chain; and whether the header is frozen. So the header answers the two
//! questions an operator and an auditor ask of a deployment -- *is this the
//! program built from that source*, and *can anyone still replace it* -- and
//! freezing it needs the first segment this prints.
//!
//! Read-only. The image id is compared against a reproducible build's: `cargo
//! build --release --locked -p kanon-methods` prints the same eight words as
//! `AGGREGATOR_ID`.

use lee_core::program::{ProgramHeader, PROGRAM_LOADER_ACCOUNT_ID};
use program_loader_core::LoaderActorState as _;

use crate::chain::{Endpoint, TIMEOUT};
use crate::Failure;

/// What the header holds, rendered for a person or a script.
#[derive(Debug, serde::Serialize)]
struct Header {
    /// The program's id: the header account, hex.
    program: String,
    /// The bytecode's image id as the eight little-endian words risc0 prints
    /// as `AGGREGATOR_ID`.
    image_id: [u32; 8],
    /// The same, as 32 bytes of hex.
    image_id_hex: String,
    /// The first segment of the chain the header points at, hex and base58:
    /// what `wallet program-loader update-header --first-segment` takes.
    first_segment: String,
    first_segment_base58: String,
    /// Whether the header is frozen. Once true the loader refuses every update.
    immutable: bool,
}

/// Reads the header.
///
/// # Errors
///
/// [`Failure::Absent`] when there is no program at the id, [`Failure::Refused`]
/// when the loader's state there is not a header, [`Failure::Chain`] when the
/// sequencer would not answer.
pub async fn run(endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let client = kanon_chain::client()
        .map_err(|error| Failure::Chain(format!("cannot build an HTTPS client: {error}")))?;

    let actor = lee_core::account::Actor::new(program, PROGRAM_LOADER_ACCOUNT_ID);
    let data = kanon_chain::account_data(&client, sequencer, &actor, TIMEOUT)
        .await
        .map_err(|error| Failure::Chain(error.to_string()))?
        .ok_or_else(|| {
            Failure::Absent(format!(
                "no program is deployed at {}: the loader holds no header there; check --program",
                hex(program.value())
            ))
        })?;
    // Since LEZ v0.4.0-rc3 (#943) the loader's state is a tagged `LoaderEntry`,
    // so a segment can never be read as a header; decode it through the
    // loader's own reader (in `program_loader_core` since v0.4.1) rather than
    // as a bare `ProgramHeader`.
    let header = ProgramHeader::from_loader_actor_state(&data).ok_or_else(|| {
        Failure::Refused(format!(
            "the loader's state at {} is not a program header (a segment, or not a loader entry)",
            hex(program.value())
        ))
    })?;

    let image_bytes: Vec<u8> = header
        .image_id
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    let rendered = Header {
        program: hex(program.value()),
        image_id: header.image_id,
        image_id_hex: image_bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        first_segment: hex(header.program_first_segment.value()),
        first_segment_base58: kanon_chain::wire_account(header.program_first_segment.value()),
        immutable: header.immutable,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&rendered)
                .map_err(|error| Failure::Bug(format!("the answer would not render: {error}")))?
        );
    } else {
        println!("program    {}", rendered.program);
        println!("image id   {:?}", rendered.image_id);
        println!("           {}", rendered.image_id_hex);
        println!(
            "segment    {} ({})",
            rendered.first_segment, rendered.first_segment_base58
        );
        println!(
            "frozen     {}",
            if rendered.immutable {
                "yes: the loader refuses every update"
            } else {
                "no: the header's key can still replace the program"
            }
        );
    }
    Ok(())
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
