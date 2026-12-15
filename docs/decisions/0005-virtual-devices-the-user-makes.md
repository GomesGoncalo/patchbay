# 5. Virtual devices the user makes, shared by wires

Date: 2026-12-15

## Context

Each audio wire to the other computer made a virtual microphone or speaker of
its own, and removed it with the wire. Many wires could not share one, nothing
like it existed on this computer, and changing where sound plays meant redrawing
every wire.

## Decision

The user makes virtual speakers and microphones on either computer. They are
saved in the config and shown as cards, but the sound server only has one while
a wire uses it, so a registry (`virtuals::Shared`) makes it for the first wire
and removes it with the last.

Wires name them as ordinary devices (`patchbay_v<n>_...`), so they reuse the
existing wires; only feeding a given microphone on the other computer needed a
new one (`FeedMic`). This supersedes the sentence in decision 2 saying virtual
devices are only created on the other computer: `AudioHost::create_virtual` now
makes them here, and `AudioServer` makes them there. The "New virtual ..." cards
stay for one-off wires.

## Consequences

- One wire changes where everything playing on a virtual speaker comes out.
- Every device needs a number in the config, never reused, so a name given to a
  deleted device is not inherited.
- A loop through two virtual speakers is not detected; only a speaker wired into
  itself is refused.
- The description other programs see is "patchbay: Virtual speaker 3", not the
  name given in patchbay.
