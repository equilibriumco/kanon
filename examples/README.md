# `examples/`

Runnable examples for the developer journeys the doc packets describe: pushing a
package, reading the canonical account, and verifying a payload in public-mode
pull.

| example | what it shows |
| --- | --- |
| `read-a-price/` | one feed, read in push mode and verified in pull mode, on one `kanon_sdk::Feed`: `doc-packets/sdk.md`'s happy path |

Each is a workspace of its own, for the reason `kanon-cli` is: reaching a
sequencer brings an HTTP stack the product lockfile does not carry. The doc
packets quote what is here, so an example that stops compiling is a
documentation defect, and CI's `build-test` and `lint` jobs build and lint each
one.

Distinct from `reference-consumers/`, which is a deliverable rather than
illustration: those are the two consumer *programs* the RFP asks for (Usability
7), each with its own tests and each demonstrating the recommended integration
pattern for one mode.
