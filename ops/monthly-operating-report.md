# Kanon operating report, {{month}}

The template an operator fills for a month's servicing of the five day-one feeds
on {{network}}, in the shape RFP-020's *Servicing and SLA* section describes.
Filing it is the operator's, and this repository provides the template rather
than the service. The measured sections are filled by
`scripts/monthly-report.py` from the operator's own logs; the others are the
operator's to write. Nothing below the measured sections is generated.

## Availability

Each feed's price judged against its registered window by `kanon freshness`,
on the chain's clock, at every scheduled check this month. *In window* counts
checks that found it fresh or going stale; a paused feed is out of service on
purpose and is left out of the share.

{{availability}}

## Signer roster

Every scheduled `kanon roster` watch this month, per gateway: how many found the
gateway serving exactly the roster, and every signer seen as a stranger or as
silent.

{{roster}}

## What it cost

From the fee ledger (`scripts/fee-ledger.py`): the relayer account's balance,
nonce and base fee, sampled on a schedule, and every deposit into it.

{{fees}}

## Incidents

<!-- Each one: when it started and ended, what consumers saw, the cause, and
what changed because of it. "None" is an answer. -->

## Changes

<!-- Roster rotations, pauses, upgrades, key changes, configuration changes,
each with its transaction or commit. -->

## Next month

<!-- Anything planned that consumers or the client should know about in advance. -->
