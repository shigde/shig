# Source provenance and adaptations

Source: https://github.com/algesten/str0m
Version: 0.26.0
Commit: `b214e10ce22a64b1190c2a089e57a8e67513dae9`

The initial extraction used the following reference files from upstream
`src/packet/`. Local comparison snapshots have since been removed; the adapted
implementations and retained tests live in `src/`:

- `mod.rs`: traits, codec metadata and dispatch; also contains unrelated codecs.
- `h264.rs`: H.264 depacketizer, packetizer, helpers and tests.
- `opus.rs`: Opus depacketizer, packetizer and tests.
- `buffer_rx.rs`: packet ordering, frame assembly and receive-buffer tests.
- `contiguity.rs`: continuity checks and tests.
- `contiguity_vp8.rs`, `contiguity_vp9.rs`: helpers referenced by continuity checks.
- `error.rs`: packet errors, including variants for other codecs.
- `LICENSE-APACHE.txt`: accompanying packet-module license.

The upstream MIT license is retained at the crate root alongside the Apache
license. Framework RTP/time types and other modules referenced by the originals
are not dependencies of the extracted crate. No str0m dependency has been added.

## Active extraction: H.264

`src/h264.rs` contains the H.264 depacketizer extracted from the reference
`h264.rs`, with its 15 depacketizer tests. Processing logic is retained; comments
and imports are adapted. The sender packetizer, standalone NAL detection helpers,
their tests and unused constants are omitted from the active module.

`src/lib.rs` provides the depacketizer trait and the reduced `CodecExtra` enum.
`src/error.rs` retains the H.264 payload errors, plus the local frame-finalization
error added for server integration.
No str0m RTP or clock types are needed at this stage, because the depacketizer
consumes payload byte slices. The reference originals are available at the source
commit recorded above.

These 15 tests cover single NAL units, Annex B and length-prefixed output,
STAP-A, FU-A reconstruction, IDR metadata, partition starts and malformed input.
They do not verify receive buffering, retransmission recovery or server integration.

## Active extraction: Opus

`src/opus.rs` contains the Opus depacketizer and its two upstream tests
(`test_opus_unmarshal` and `test_opus_is_partition_head`). Processing logic is
retained; imports and documentation are adapted. The sender packetizer and its
tests are omitted. No additional dependencies or error variants are needed.

Every RTP payload is treated as a complete partition, regardless of the marker
bit. Bytes are copied unchanged, empty payloads are accepted, and codec metadata
is left unchanged. This does not validate or decode Opus; one Opus packet may
contain multiple encoded audio frames.

## Implementation review guide

### Active extraction: packet insertion

`src/buffer_rx.rs` adapts the reference `push_entry` insertion logic. The buffer
is generic over `Depacketizer`, replacing str0m's multi-codec dispatch enum.
It stores extended sequence numbers, metadata, shared payloads and codec boundary
flags. It retains the upstream packet limit and `hold_back == 0` cutoff exception.
The private processed cutoff is advanced by `pop()`; insertion tests also set it
directly to verify cutoff filtering independently.

Six focused adaptation tests cover out-of-order arrival across an already
extended wire-counter wrap, duplicate preservation, the processed cutoff,
overflow insertion/eviction, H.264 boundary flags and Opus partition boundaries.
They do not implement or test timestamp extension, candidate detection or output.

Upstream depacketized-output caches, padding handling, maximum
media-time tracking and recovery are not imported in this insertion-only step.

### Active extraction: candidate detection

`frame_candidates()` adapts the reference `update_segments()` boundary scan.
It exposes sequence ranges and timestamps through `FrameCandidate` rather than
upstream queue-index tuples. Candidate data is rebuilt lazily after insertion;
packet consumption is implemented separately in `pop()` without an output cache. Consecutiveness uses
checked addition on the extended sequence number, avoiding integer wraparound.

Seven additional tests cover late fragment completion, earliest arrival time,
multiple NAL starts, timestamp fallback with and without a sequence gap, orphan
tails, individual Opus candidates and candidate invalidation after eviction.

The input/output containers are now adapted in `src/frame.rs`: `RtpMeta` uses
the existing `rtc-rtp` header and a shared `rtc-rtcp` sender report. `Depacketized`
retains output bytes, packet metadata, continuity and codec metadata. `SeqNo`
and `MediaTime` hold caller-supplied extended counters; `RtpCounterExtender` now
provides extension separately. Sender-report correlation is now available in
`SenderClock`; session playback synchronization remains separate. The original
str0m convenience methods and extension-merging logic have not been imported.

### Active extraction: frame-count-based output

`pop()` adapts the count-only H.264/Opus path of upstream `pop_frame()` and
`depacketize()`. It assembles only an eligible candidate, without the upstream
pre-depacketization cache. Candidates following a sequence gap wait until the
candidate count reaches `hold_back`. Initial output is considered contiguous,
matching upstream. Candidates delimited by a timestamp change are eligible in
this mode even without a tail; this identifies a boundary, not codec validity.

Successful output and depacketization errors consume the candidate and preceding
queued packets, then advance the processed cutoff. Later sequence-based candidate
ranges remain valid, so consumption does not trigger a full boundary scan.
This path has no padding-specific continuity logic, timeout or recovery deadline.
Seven additional tests cover fragmented IDR assembly, metadata, retained
candidates, count-based gap waiting, late recovery, error consumption,
timestamp-delimited output and zero-hold-back behavior.

### Active extraction: timeout-based output

`pop_with_timeout(now, timeout)` adapts the timed `pop_frame()` path, while
`poll_timeout(timeout)` exposes a caller-driven wakeup deadline. Incomplete
prefixes and timestamp-delimited candidates without a tail expire before later
frames can proceed. A complete candidate following a sequence gap can proceed
on either the frame-count threshold or its timeout. Expiration is tracked
separately from ordinary processing so the next output records a discontinuity.

Six deterministic tests cover the exact deadline without new input, late fragment
completion, missing-marker expiration, complete-frame gap timeout, independent
deadlines for younger frames and incomplete-frame waiting despite `hold_back`.
No external recovery deadline, NACK handling or default timeout is added.

### Active extraction: external recovery deadlines

`recovery_candidate()` adapts the upstream helper using half-open extended
sequence ranges and the next tail-ended candidate's earliest arrival time.
`pop_with_recovery(now, deadline)` adapts upstream recovery waiting with a
per-call deadline rather than persistent `wait_for_recovery` state and a setter.
`None` means pending recovery. Contiguous output and the upstream count threshold
for complete gap candidates remain available. Incomplete data requires an actual
deadline before expiration.

After expiring one incomplete range, this API returns control for deadline
recalculation, rather than reusing the deadline for another frame. Callers must
re-evaluate recovery after consumption and schedule the deadline themselves.
Six adaptation tests cover pending recovery, deadline extension, exact expiration,
gap release, late completion, deadline scope and upstream count-threshold behavior.
RTT statistics, NACK register logic and session/runtime integration are not copied
or implemented in this step.

### Active extraction: RTP counter extension

`src/counter.rs` copies the `mk_extend!` macro from upstream `src/rtp/header.rs`
at the reference commit, instantiating only its 16-bit and 32-bit helpers. Four
upstream tests preserve its wraparound and initial-zero behavior. Unused 7-bit,
8-bit and 15-bit helpers and unrelated RTP header code are not imported.

The local `RtpCounterExtender` wraps these helpers with per-stream high-water
references for sequence numbers and timestamps. References do not move backwards
on late arrivals. Its public wrapper rejects the raw helper's unsigned mapping
of an unrepresentable previous epoch, or an overflowing next epoch, without
updating either reference. The raw helpers remain unchanged.

Six adaptation tests cover late packets across wraparound, duplicates, shared
frame timestamps, independent counters, rejection without state mutation,
multiple sequence cycles and assembly through the receive buffer. The caller
must separate SSRCs, normalize RTX and reset state on stream restart. This does
not copy upstream pause detection, clock synchronization or SRTP packet indexing.

## Local sender-clock correlation

`src/sender_clock.rs` is a local implementation of RTCP RTP/NTP correlation using
the existing `rtc-rtcp::SenderReport`. It is not extracted str0m clock-sync code:
str0m's `StreamRx::set_sender_info` extends and forwards sender-report metadata;
the application correlates tracks. The local MoQ checkout's
`rs/moq-webrtc/src/session.rs` (`SenderAnchor` / `IngestClock`) was inspected as
reference for that separation. Its session timeline, arrival fallback and group
transition logic have not been copied or implemented here.

`SenderClock` anchors an SSRC and fixed clock rate to a newer nonzero-NTP report,
extending the report's RTP counter relative to a nearby extended packet time.
It then extrapolates using integer microseconds. Seven tests cover common
audio/video time, absent reports, earlier/later media, RTP wrap, NTP fractions,
invalid/stale reports and updated correlations. No server integration or
playback-time smoothing is included.

## Adapted MoQ playback clock

Source: https://github.com/moq-dev/moq
Package: `moq-webrtc` 0.3.12
Reference commit: `bc6157bd683ca1c9b34bb8f0a1b77695170f4237`
Source file: `rs/moq-webrtc/src/session.rs` (`IngestClock`, `IngestTrackClock`,
`Mapped`, epoch selection, step detection and clamping).

`src/playback_clock.rs` adapts that timeline logic using standard `Instant`,
SSRC keys, MediaBridge's `MediaTime` and `SenderClock`, without MoQ, str0m or kio
dependencies. MIT and Apache-2.0 notices are retained in `licenses/moq/`.

Local differences: the stream set and clock rates are configured up front;
unconfigured streams and invalid media times are rejected without state mutation;
both fallback and sender-based output are clamped against previous output.
The upstream 20 ms step threshold is retained. `MappedTime` flags signal a
deferred/applied step but do not create discontinuities or manipulate groups.

Nine adaptation tests cover arrival rebasing, RTP deltas independent of jitter,
earlier packet arrival despite later dequeue, transition readiness, sender-clock
alignment, deferred steps, newer-report corrections, fallback monotonicity,
inactive/single-track behavior and invalid-input rejection. No server integration,
frame admission/drop policy, keyframe request or group transition is added.

## Server integration additions

The server selects MediaBridge for H.264/Opus in
`src/sfu/relay/publisher/bridge.rs`; other codecs retain GStreamer. See
`doc/architecture/media-bridge.md` for the integration policy and limitations.

`push_padding()` records pure padding without creating codec boundaries, with
padding-aware sequence continuity and assembly. The generic depacketizer gains
default `reset_frame()` and `finish_frame()` hooks. H.264 clears FU state before
each candidate and rejects a still-open FU at its frame boundary, preventing
cross-frame contamination. These are local changes to the original payload-only
depacketizer. Two additional buffer tests cover padding and missing-FU-end
recovery. Existing direct depacketizer tests retain their upstream behavior;
frame-finalization checks run when using the receive buffer.

`RtpCounterExtender::extend_padding()` advances sequence state without allowing
padding timestamps to initialize or move the media clock. A further test covers
padding before media and across timestamp rollover.

## Review order

The original extraction followed this order; source paths below refer to the
upstream commit recorded above:

1. `mod.rs`: identify the input, output, depacketizer trait and codec metadata.
2. `h264.rs`: trace single NAL units, STAP-A and FU-A into encoded frame bytes.
3. `opus.rs`: trace an audio payload into an encoded audio frame.
4. `buffer_rx.rs`: trace ordering, frame boundaries, waiting and packet loss.
5. Continuity helpers and errors: retain only what H.264 and Opus require.

H.264 and Opus depacketizer tests run in MediaBridge. Tests for omitted upstream
components remain available in the original repository, rather than as local
comparison snapshots.

```mermaid
flowchart LR
    RTP["RTP payload + RtpMeta"] --> Buffer[DepacketizingBuffer]
    Buffer --> Dispatch[CodecDepacketizer]
    Dispatch --> H264[H264Depacketizer]
    Dispatch --> Opus[OpusDepacketizer]
    H264 --> Frame["Depacketized: bytes + time + metadata"]
    Opus --> Frame
    Continuity[Contiguity] --> Buffer
```
