# What the relayer centralises, and what it trusts

M4-10. The push path has a single operator and a single data provider. Both are
deliberate, and neither is hidden by the cryptography.

The claims are listed first, each with where to check it. The reasoning follows.

| | claim | where |
| --- | --- | --- |
| 1 | **One key writes.** Every instruction but `submit_price` is gated on one authority, held in one account the program owns; in push mode a published price is whatever the operator's relayer submitted. | [\[M2-06:01\]][m206], `aggregator-program/src/admin.rs` |
| 2 | **One data provider.** Every package comes from `redstone-primary-prod`, and its five signers are RedStone's. Kanon verifies them against a per-feed `FeedConfig`; it does not choose them. | `FEEDS.md`, `verifier-core/src/feed.rs` |
| 3 | **The gateways are a redundancy list, not a quorum.** The first to answer wins, and its packages are used alone. | `kanon-relayer/src/lib.rs`, `RELAYER.md` |
| 4 | **The example's two gateways are one provider.** Same operator, same WAF, same DNS zone. | `kanon-relayer/relayer.example.toml` |
| 5 | **Signatures bound what a gateway can do, not whether it does it.** A gateway can withhold, delay or replay; it cannot forge a price. | [ADR 19][adr19], `verifier-core` |
| 6 | **Staleness is the backstop, and it is the consumer's to set.** `max_age_ms` is per feed and checked against the chain's own clock. | [ADR 13][adr13], [ADR 18][adr18] |
| 7 | **Pull mode removes the operator, not the provider.** The consumer supplies the signer set and verifies a payload itself; the payload is still RedStone's. | [ADR 2][adr2], `pull-lib` |

## One key writes

In push mode the account a consumer reads is written by one signer: the
operator's. Nothing in the program lets a second party correct it, and nothing
lets a consumer tell a price the operator chose not to submit from one that did
not exist. **Liveness is entirely the operator's**, which is what the SLA is for
and why the relayer's logs are a deliverable rather than a convenience.

What the operator cannot do is invent a price. A submission carries RedStone's
signatures and the program verifies them against the registered signer set before
it writes, so the operator's power is over *whether* and *when*, not *what*.

## One data provider, and what the gateways add

All five feeds come from one RedStone data service, verified against one roster of
five signers at a threshold of three. That roster is RedStone's to change; Kanon
checks membership and count.

The gateway list is redundancy against a gateway being down, not a second
opinion about the price. A round asks every configured gateway at once and takes
the **first success**; the winner's packages are the round's packages. Asking
three gateways does not make a price more trustworthy — the signatures already
decide that — it makes a *missed round* less likely.

**This is worth being blunt about: the shipped example's two gateways are the
same provider.** `oracle-gateway-1.a.redstone.finance` and
`oracle-gateway-2.a.redstone.finance` share an operator, a DNS zone, and by all
appearances a WAF. A bot challenge, an expired certificate or a routing change
reaches both at once. Treat them as one endpoint with two addresses when
reasoning about availability; it is also why the daemon needs three consecutive
refusing rounds before it concludes the configuration is wrong rather than one
(see `RELAYER.md`).

## What a hostile gateway can and cannot do

It cannot forge. Every value is recovered from the digits the gateway sent by
asking which candidate the reported signer's signature agrees with, so bytes a
verifier would reject never become a submission — they are dropped with a reason.

It can:

- **withhold** — serve nothing usable, so a round produces no price;
- **delay** — answer slowly, up to the configured timeout;
- **replay** — serve a genuine but old package.

The first two cost a round and show up as `reason` codes and a failure streak.
The third is what `max_age_ms` exists for: a package older than the feed's window
is refused against the chain's own clock, not the host's. A consumer that sets a
long window accepts a correspondingly long replay.

Plaintext makes the first two easier and is refused for that reason, except on
loopback — the packages are signed, so TLS is not what makes them trustworthy;
what it buys is that a party on the path cannot silently drop a round or learn
which feeds this relayer watches.

## What pull mode changes

Pull removes the operator from the trust path: the consumer holds the signer set,
receives a payload out of band, and verifies it inside its own program. There is
no account anybody else wrote, and no liveness dependency on Equilibrium.

It does not remove RedStone. The payload is still theirs and the signers are
still theirs. A consumer choosing pull is choosing to trust one data provider
without also trusting one relayer operator.

## What would actually decentralise this

Not more gateways. The concentrations are the signer roster and the single
writer, so:

- **more than one data service**, cross-checked, would address the roster — and
  is out of scope here: a feed's `FeedConfig` carries one signer set and one
  threshold, so "two services agreeing" is not a thing the verifier can express;
- **more than one submitter**, with the program accepting whichever arrives
  first, would address the writer — and needs an authorisation model the program
  does not have. [\[M2-06:01\]][m206] records where the one authority it does
  have comes from.

Both are product decisions rather than omissions, and neither is a requirement of
this milestone. They are named here so that "decentralised oracle" is not read
into a design that is a verified feed with one operator.

[adr2]: adr/0002-one-verification-core-shared-by-both-modes.md
[adr13]: adr/0013-staleness-is-measured-against-the-lez-clock-program.md
[m206]: adr/unnumbered-M2-06-where-the-admin-authority-comes-from.md
[adr18]: adr/0018-timestamp-validity-is-two-sided-and-costs-one-signer.md
[adr19]: adr/0019-conformance-against-captured-redstone-payloads.md
