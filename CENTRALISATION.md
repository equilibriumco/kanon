# What the relayer centralises, and what it trusts

M4-10. The push path has a single operator and a single data provider. Both are
deliberate, and neither is hidden by the cryptography.

The claims are listed first, each with where to check it. The reasoning follows.

| | claim | where |
| --- | --- | --- |
| 1 | **One key writes.** Every instruction but `submit_price` is gated on one authority, held in one account the program owns; in push mode a published price is whatever the operator's relayer submitted. | [\[M2-06:01\]][m206], `aggregator-program/src/admin.rs` |
| 2 | **One data provider, and a roster we chose.** Every package comes from `redstone-primary-prod`. The five signers registered for each feed are the ones *observed* signing during a five-minute window — picked by us, held on chain, and changeable only by claim 1's authority. Not synchronised with RedStone. | `FEEDS.md`, [ADR 30][adr30], `verifier-core/src/feed.rs` |
| 3 | **The gateways are a redundancy list, not a quorum.** The first to answer *usably* wins, and its packages are used alone. | `kanon-relayer/src/lib.rs`, `RELAYER.md` |
| 4 | **The example's two gateways are one provider.** Same operator, same WAF, same DNS zone. | `kanon-relayer/relayer.example.toml` |
| 5 | **Signatures bound what a gateway can do, not whether it does it.** A gateway can withhold, delay or replay; it cannot forge a price. | [ADR 19][adr19], `verifier-core` |
| 6 | **Staleness is the backstop, and it is the consumer's to set.** `max_age_ms` is per feed and checked against the chain's own clock. | [ADR 13][adr13], [ADR 18][adr18] |
| 7 | **Pull mode removes the operator, not the provider.** The consumer supplies its own signer set and verifies a payload itself; the payload is still RedStone's, and choosing the set is still somebody's judgement rather than a roster read. | [ADR 2][adr2], `pull-lib` |
| 8 | **Until the header is frozen, one key can replace the program.** On LEZ v0.3 the program is its loader header account, deployed *mutable*: the header's key can point it at new code, which would own every price shard. Separate from claim 1's admin key, and ended for good by one `UpdateHeader { immutable: true }`. | [\[M5-00:01\]][m500] |

## One key writes

In push mode the account a consumer reads is written by one signer: the
operator's. Nothing in the program lets a second party correct it, and nothing
lets a consumer tell a price the operator chose not to submit from one that did
not exist. **Liveness is entirely the operator's**, which is what an operator's
SLA would be for and why the relayer's logs are a deliverable rather than a
convenience.

What the operator cannot do is invent a price. A submission carries RedStone's
signatures and the program verifies them against the registered signer set before
it writes, so the operator's power is over *whether* and *when*, not *what*.

## One data provider, and what the gateways add

All five feeds come from one RedStone data service, verified against one roster of
five signers at a threshold of three.

**That roster is ours, not RedStone's, and an earlier version of this document
said the opposite.** `FEEDS.md` is explicit about where it came from: a
five-minute sample shows which signers *did* sign, which is not which signers
*may*, and nothing reads a roster endpoint. So the set on chain is the set
observed to be live in one window of one afternoon, and it moves only when an
operator calls `update_signer_set` — the same single authority as claim 1.
@diogofriggo caught the misattribution on #83, and it mattered: this is the
document whose job is to list the concentrations, and that sentence handed one of
them to somebody else.

The failure mode it hides is a liveness one, and nobody is watching for it. If
RedStone rotates a signer, packages from the new one verify against nothing and
the feed keeps checking the old set until a human notices and submits an update.
That is not a verification failure — the adaptor is behaving exactly as
registered — so it surfaces as a feed that quietly publishes less often, or
stops, with correct-looking logs. The answer to it is an operator, not a
verifier.

The gateway list is redundancy against a gateway being down, not a second
opinion about the price. A round asks every configured gateway at once and takes
the first that answers **usably**: a gateway serving 200 with nothing
reconstructible for any configured feed disqualifies itself, and the round retries
the others. The winner's packages are then the round's packages, alone. Asking
three gateways does not make a price more trustworthy — the signatures already
decide that — it makes a *missed round* less likely, and dropping a gateway that
answered uselessly is the one thing the list buys beyond uptime.

**This is worth being blunt about: the shipped example's two gateways are the
same provider.** They are two (gateway, key) pairs RedStone hands out, and in
the example the same authenticated gateway, `oracle-gateway.a.redstone.finance`,
under two keys. The open gateways before it, `oracle-gateway-1.a` and `-2.a`,
shared an operator, a DNS zone and by all appearances a WAF -- and RedStone
retired both at once in November 2026 (`FEEDS.md`, *Gateways*), which is the
point made for us. A bot challenge, an expired certificate, a routing change or
a revoked key reaches both at once. Treat them as one endpoint with two
addresses when reasoning about availability; it is also why the daemon needs a heartbeat of
refusing rounds before it concludes the configuration is wrong, rather than a
single refused round (see `RELAYER.md`).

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

## Who may change the program

On LEZ v0.3 a program is not its image id. It is the program-loader header
account that points at the image, and every address Kanon derives -- feeds,
price accounts, the admin config -- hashes that account. Kanon deploys the
header **mutable**, so a fix keeps every one of those addresses, and nothing a
consumer holds has to move.

The cost is claim 8. The header's key can replace the code at the program's
address, and code swapped in that way writes the price shards like the
original did. That key is not the admin key, and it should not be the same
key: the admin changes *what* the program trusts, the header key changes *what
the program is*. A consumer that wants to rely on the code it audited checks
the header's image id against the one this repository builds, and watches it.

It ends in one transaction. `UpdateHeader { immutable: true }` freezes the
header for good, after which a fix means a new deployment at new addresses,
which reference consumer A follows with `UpdateAggregator`. An operator freezes
it once the code is audited, or before any mainnet deployment, whichever comes
first.
[\[M5-00:01\]][m500] records the decision.

## What pull mode changes

Pull removes the operator from the trust path: the consumer holds the signer set,
receives a payload out of band, and verifies it inside its own program. There is
no account anybody else wrote, and no liveness dependency on Equilibrium.

It does not remove RedStone, and it does not remove the problem claim 2 names
— it moves it. The payload is still RedStone's, and the consumer still has to
decide which signers to accept, from the same kind of evidence: what it saw
signing, not what it was told may sign. A consumer choosing pull is choosing to
trust one data provider and its own roster, instead of one data provider, one
roster, and one relayer operator.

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
[m500]: adr/unnumbered-M5-00-kanon-on-lez-v0-3.md
[adr30]: adr/0030-the-signer-set-stays-per-feed.md
[adr18]: adr/0018-timestamp-validity-is-two-sided-and-costs-one-signer.md
[adr19]: adr/0019-conformance-against-captured-redstone-payloads.md
