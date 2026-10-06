#!/usr/bin/env python3
"""What the operator scripts share: which endpoints they will talk to, and how
a LEZ account id is written on the wire.

Imported by `fund-from-bedrock.py`, called by `deploy-aggregator.sh`, and held
to the Rust implementations by `traceability/tests/scripts_lez.rs`:

    python3 scripts/lez.py check-url <url>     # exit 0 if usable, 2 and why if not
    python3 scripts/lez.py base58 <hex>        # a 32-byte account id, as the wire spells it
    python3 scripts/lez.py hex <base58>        # and back

# Endpoints

`https`, or plain `http` to this machine only: plaintext is for a local
sequencer or Bedrock node, nothing else. The authority is parsed rather than
prefix-matched, because `http://127.0.0.1.evil.tld` is an ordinary DNS name, and
a URL carrying userinfo (`http://localhost@evil.example`) names the host after
the `@`. It is the rule `kanon-relayer` applies to its gateways and sequencer,
and its test's list of hostile URLs is this file's too.

# Base58

Not a plain base conversion: each leading zero byte is written as a `1`. An
encoder that drops them addresses a different account, and the sequencer answers
about that one rather than failing -- `kanon-chain`'s
`a_leading_zero_byte_is_a_leading_one_rather_than_dropped` is the same rule.
"""

import re
import sys
from urllib.parse import urlsplit

B58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
LOOPBACK = {"127.0.0.1", "localhost", "::1"}
# A host, bracketed IPv6 or a name or IPv4, then an optional port, and nothing
# else: no userinfo, no stray characters after a bracket.
AUTHORITY = re.compile(r"^(?:\[(?P<v6>[0-9A-Fa-f:]+)\]|(?P<name>[A-Za-z0-9.-]+))(?::(?P<port>\d{1,5}))?$")


class Refused(Exception):
    """An argument that cannot be right; nothing was sent."""


def check_url(url, flag="the URL"):
    """`url` without a trailing slash, or `Refused` saying why not."""
    try:
        parts = urlsplit(url)
    except ValueError as error:
        # `urlsplit` validates a bracketed host itself, and a URL it cannot
        # split is refused like any other, exit 2, never a traceback: in the
        # funding script exit 1 means "the deposit may still land".
        # @diogofriggo on #115.
        raise Refused(f"{flag} is not a URL ({error}): {url}") from None
    if parts.scheme not in ("http", "https"):
        raise Refused(f"{flag} must be https, or http on loopback: {url}")
    match = AUTHORITY.match(parts.netloc)
    if not match or (match["port"] and not 0 < int(match["port"]) < 65536):
        raise Refused(f"{flag} has no usable host, or carries credentials: {url}")
    host = match["v6"] or match["name"]
    if parts.scheme == "http" and host not in LOOPBACK:
        raise Refused(f"{flag} must be https, or http on loopback: {url}")
    return url.rstrip("/")


def base58(raw):
    """Bytes as base58, each leading zero byte a `1`."""
    zeros = len(raw) - len(raw.lstrip(b"\0"))
    n = int.from_bytes(raw, "big")
    out = ""
    while n:
        n, r = divmod(n, 58)
        out = B58[r] + out
    return "1" * zeros + out


def account_bytes(text):
    """A LEZ account id, as 64 hex characters or base58, to its 32 bytes."""
    if len(text) == 64:
        try:
            return bytes.fromhex(text)
        except ValueError:
            pass
    zeros = len(text) - len(text.lstrip("1"))
    n = 0
    for c in text:
        if c not in B58:
            raise Refused(f"{text!r} is neither 64 hex characters nor base58")
        n = n * 58 + B58.index(c)
    body = n.to_bytes((n.bit_length() + 7) // 8, "big") if n else b""
    raw = (b"\0" * zeros + body).rjust(32, b"\0")
    # Canonical spelling only. Anything shorter than 32 bytes would otherwise
    # be padded into a different, valid account: drop the last character of a
    # pasted id and it still decodes. @diogofriggo on #115.
    if len(raw) > 32 or base58(raw) != text:
        raise Refused(f"{text!r} is not a 32-byte account id in base58")
    return raw


def main(argv):
    try:
        match argv:
            case ["check-url", url]:
                print(check_url(url))
            case ["base58", text]:
                print(base58(account_bytes(text)))
            case ["hex", text]:
                print(account_bytes(text).hex())
            case _:
                print(__doc__.split("\n\n")[1], file=sys.stderr)
                return 2
    except Refused as error:
        print(f"refused: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
