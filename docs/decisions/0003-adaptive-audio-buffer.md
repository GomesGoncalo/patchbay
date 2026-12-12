# 3. Set the audio buffer per wire, fixed or adaptive

Date: 2026-12-11

## Context

Every audio wire queued at most 80 ms, dropping the oldest audio beyond that,
and resumed playing as soon as any audio arrived. No single number suits every
link: on a poor one, audio arrives late and playback breaks up again and again,
while a good one could run with less delay.

## Decision

Each audio wire has two numbers, a *margin* held back before playing resumes
after running dry and a *backlog* that may queue behind it, and one of two modes:

- **Fixed** uses the two numbers as set. The default, no margin and 80 ms of
  backlog, behaves as before.
- **Adaptive** picks the margin itself, with a backlog of 80 ms. It starts at
  40 ms. Audio that is late or dropped grows it by half, or by 10 ms if that is
  more, up to 300 ms; the signs of one stall, within 250 ms, count once. After
  10 s without trouble it gives 5 ms back, down to 10 ms.

The play thread takes the player to have run dry when audio comes more than
25 ms after it should have played out, because the `Player` trait only offers
writing. Changing the buffer resizes it in place, so the wire is not
interrupted.

The controller (`src/adaptive.rs`) is pure and is given the time, so it is
tested without audio or waiting.

## Consequences

- A wire on a poor link trades delay for fewer gaps, and gets the delay back
  slowly once the link improves.
- Lateness is inferred from the clock, so a busy computer can look like a poor
  link.
- The adaptive constants are not settings. Changing them means changing the code.
- Video wires have no such buffer.
