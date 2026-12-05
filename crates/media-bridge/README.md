# MediaBridge

RTP depacketization and encoded frame assembly for Shig, without a str0m dependency.

Initial scope: H264 and Opus. Selected packet-processing implementations and their
tests will be adapted from str0m to Shig's RTP objects. The existing WebRTC lobby,
GStreamer pipeline, MoQ publishing, and recording paths are unchanged.

The H.264 depacketizer is compiled in `src/h264.rs`, with 15 upstream tests.
It handles single NAL units, STAP-A and FU-A, with Annex B output by default
and optional length-prefixed output. It expects ordered payloads supplied by a
frame-aware receive buffer. The Opus depacketizer is compiled in `src/opus.rs`,
with two upstream tests. It passes compressed payload bytes through without
decoding them.

`src/buffer_rx.rs` implements receive-packet insertion: ordering by extended
sequence number, duplicate rejection, processed-cutoff filtering and the upstream
4,096-packet limit. `frame_candidates()` identifies contiguous packet ranges using
codec boundary flags and media time. It does not consume packets or emit frames.
`pop()` assembles the oldest eligible candidate and advances the processed cutoff.
It waits across sequence gaps until `hold_back` candidates are available, then
marks the next output non-contiguous. Later candidate boundaries are retained
after consumption. `pop_with_timeout(now, timeout)` also expires incomplete frames
and bounds waiting across gaps. `poll_timeout(timeout)` provides the next wakeup
deadline without spawning a timer. `recovery_candidate()` identifies the range
preceding a tail-ended candidate; `pop_with_recovery(now, deadline)` accepts an
external recovery deadline instead of a local timeout. RTT/NACK-based deadline
calculation belongs to the caller, not this crate. No timeout value is selected by the crate.
The server selects MediaBridge for H.264/Opus with NACK-aware video recovery
and a separate 50 ms audio timeout; other
video codecs keep GStreamer. See [Server Integration](../../doc/architecture/media-bridge.md).

`src/frame.rs` defines the receive-buffer input/output containers using the
server's existing RTP header and RTCP sender report types. Extended sequence
numbers and RTP timestamps must be supplied by the caller. `RtpCounterExtender`
in `src/counter.rs` provides this extension for one stream with a fixed clock
rate, using str0m's nearest-cycle helpers. Late packets do not move its reference
state backwards.

`SenderClock` in `src/sender_clock.rs` maps a stream's extended RTP time to
sender-clock microseconds using RTCP Sender Reports. Audio/video correlation
requires a common sender clock. It returns no mapping before a valid report.
`PlaybackClock` in `src/playback_clock.rs` maps a fixed set of related streams to
one nonnegative timeline. Startup is anchored to each stream's first packet
arrival, then follows RTP deltas. Once every configured stream has media and a
valid sender report, it switches to their common sender clock without rewinding
output. Forward steps exceeding 20 ms are deferred until a caller-provided group
boundary. It returns transition flags; group handling remains the caller's task.

The original str0m comparison snapshots have been removed. The active adapted
implementations and their tests live in `src/`. See [UPSTREAM.md](UPSTREAM.md)
for source provenance and adaptation details.

Run the active module's tests with `cargo test --offline -p media-bridge` from
the server workspace.

## Upstream and licensing

Upstream: <https://github.com/algesten/str0m>, local checkout version 0.26.0.
Reference commit: `b214e10ce22a64b1190c2a089e57a8e67513dae9`.

The upstream MIT license and the Apache-2.0 license accompanying its packet module
are preserved here. When importing code, record the source commit and file paths
and retain any additional file-specific copyright or attribution notices.

The playback-clock adaptation is from `moq-dev/moq` (`moq-webrtc` 0.3.12).
Its MIT and Apache-2.0 notices are retained in `licenses/moq/`; see `UPSTREAM.md`
for the source commit and adaptation details.
