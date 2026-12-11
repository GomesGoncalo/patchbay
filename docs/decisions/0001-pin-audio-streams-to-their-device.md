# 1. Pin audio streams to their device

Date: 2026-12-11

## Context

When a device disappears, PulseAudio and PipeWire move its streams to another
device. A wire from an unplugged capture card went on recording the default
microphone, so the other computer received it while the wire showed as running.

## Decision

Open every stream with `PA_STREAM_DONT_MOVE`, so that it fails when its device
goes away. The usual retry of failed wires reconnects it when the device is back.

PulseAudio's simple API cannot set stream flags, so `src/pulse.rs` uses the
asynchronous API, with one main loop per stream driven by the thread using it.

## Consequences

- A wire never carries a device the user did not choose.
- Streams cannot be moved from a mixer such as `pavucontrol`; change the wire
  instead.
- There is more connection handling code than with the simple API.
