# Kanon feeds for any LEZ 0.4 program

Two libraries that let a LEZ 0.4 program use Kanon's price feeds (U5):

| crate | mode | a program gets |
| --- | --- | --- |
| `kanon-feeds-pull` | **pull**: verify a signed RedStone payload inside the program | an authority, a trust per feed, and a verified price |
| `kanon-feeds-push` | **push**: read the price Kanon's aggregator published | an authority, a price source per feed, and an asserted bound |

They are two crates, not one, because of F9: a program that uses only pull must
not depend on any aggregator crate. `kanon-feeds-pull` depends on none, and CI's
`pull has no aggregator dependency` job checks its closure.

Up to LEZ v0.2 these were SPEL extensions (M4-17). SPEL has no 0.3 or 0.4
support, and on 0.4 a program is a handler of messages, so they are now plain
libraries: a dependency and one call in the program's handler.

## Hooking a program in

**1. The dependency**, in the program's guest `Cargo.toml`:

```toml
kanon-feeds-pull = { git = "https://github.com/equilibriumco/logos-kanon-dev", rev = "<commit>" }
kanon-feeds-push = { git = "https://github.com/equilibriumco/logos-kanon-dev", rev = "<commit>" }
```

**2. The route**, at the top of the handler. Each half's messages start with an
8-byte tag (`sha256("kanon::feeds::pull")[..8]`, and `…push`), so the
program's own messages pass through untouched:

```rust
match kanon_feeds_pull::route(input, &PULL_GENESIS) {
    kanon_feeds_pull::Routed::NotOurs => {}
    kanon_feeds_pull::Routed::Done(done) => return done,
    kanon_feeds_pull::Routed::Verified(verified) => { /* use verified?.price_q64 */ }
}
match kanon_feeds_push::route(input, &PUSH_GENESIS) {
    kanon_feeds_push::Routed::NotOurs => {}
    kanon_feeds_push::Routed::Done(done) => return done,
    kanon_feeds_push::Routed::Asserted(asserted) => { /* the price is at least asserted?.at_least_q64 */ }
}
```

That gives the program six authority and registration calls per half:
- establish, nominate and accept the authority;
- register, change and retire a feed.

Their accounts, seeds and error codes are the reference consumers'.

**3. Ask for a price.** An actor of the program sends a request to the feed's
actor, and the answer comes back to it as a second delivery:

```rust
// pull: the trust verifies `payload` against its roster and your pair
Response::keep_state().send(kanon_feeds_pull::verify(&program, kanon_feeds_pull::Request {
    feed_id, base_asset, quote_asset, payload, reply: my_bytes,
}))
// push: the source has the aggregator assert the price is at least `at_least_q64`
Response::keep_state().send(kanon_feeds_push::read(&program, kanon_feeds_push::Request {
    feed_id, base_asset, quote_asset, at_least_q64, reply: my_bytes,
}))
```

`reply` is the program's own bytes, carried through unread, so the actor knows
what an answer is for. `route` accepts an answer only from the trust or source
of the feed it names, and refuses a forged one with a code.

**4. Declare the actors.**
- **Pull:** a transaction that asks for a pull price declares the feed's trust,
  `kanon_feeds_pull::trust_actor`.
- **Push:** a push read declares the feed's source,
  `kanon_feeds_push::source_actor`, and the aggregator's price account,
  `kanon_feeds_push::price_actor`.
- **Authority calls:** every authority call declares the half's config,
  `config_actor`, and the call's feed actor where it has one.

## Why it has this shape

On LEZ 0.4 an actor sees only its own account's state. So a program cannot read
a feed's registration itself: the trust actor that holds the roster is the one
that verifies, and a push read is the aggregator's own assertion, `AssertPrice`,
not a value. That gives two properties:
- **Pull:** the roster a payload is verified against is always the program's
  registration, never the caller's.
- **Push:** a refused assertion fails the whole transaction, answer included.

Freshness is the chain's to enforce. Each half binds the transaction to the
window in which the price is fresh:
- **pull:** the trust's window;
- **push:** the source's `max_age_ms`, which the aggregator applies.

## Before the program is usable

**The genesis keys are build inputs, one per half.** After deploying, each key
calls its half's `EstablishAuthority` once, then registers feeds. A key left
unset is all zeros, which `EstablishAuthority` refuses. A build nobody
configured therefore cannot be configured by whoever acts first.

**Codes:**

| block | whose |
| --- | --- |
| 12xx, 15xx–20xx | the pull reference consumer's |
| 12xx, 20xx | the aggregator-read reference consumer's |
| 22xx | the pull half's routing |
| 23xx | the push half's routing |

## The sample

`kanon-feeds/sample` is a complete program built on both halves. It records, on
each caller's own account, the last price it verified and the last bound it had
asserted.
- **Tests:** `tests/feeds.rs` drives it through LEZ's executor, beside the real
  aggregator, over the committed RedStone captures.
- **Guest:** `guest/` is the same program as LEZ executes it. `kanon-methods`
  builds it to a riscv32 ELF with the product's guests.
