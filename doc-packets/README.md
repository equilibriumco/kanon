# Doc packets

The sources of the doc packets RFP-020 asks for (Supportability 5 and 6),
written on logos-docs' template, `resources/templates/doc-packet.md`. Each is
filed there as an issue labelled `type:journey`; Logos's docs team writes the
published page from it, and we review that page on their pull request.

| packet | journey | requirement |
| --- | --- | --- |
| `sdk.md` | using a price from a program or module, in either mode, and choosing between them | S5 (M5-04) |
| `cli.md` | operating a push feed: deploy, register, publish, read, relay | S6 (M5-05) |

Kept here, beside the code, so a packet that stops matching the commands it
quotes is a diff someone can see. The outputs in them were captured against a
real LEZ sequencer, not written by hand.
