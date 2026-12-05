# MediaBridge Server Integration

H.264 with Opus now selects MediaBridge automatically in `HangPublisher::run()`.
VP8, VP9, H.265 and AV1 keep the existing GStreamer path. The H.264 publisher does
not initialize GStreamer, create an appsrc/appsink pipeline or use its frame queue.
The server still links GStreamer for the compatibility path and existing tests.

```mermaid
flowchart LR
    WebRTC[WebRTC receive track] --> Input[Bounded RTP channel with arrival time and sender report]
    Input --> Counters[RTP counter extension]
    Counters --> Buffers[Per-stream packet buffers]
    Buffers --> Frames[H.264 / Opus depacketizers]
    Frames --> Clock[Shared playback timeline]
    Clock --> Import[moq-mux track importers]
    Import --> Origin[Embedded MoQ origin and recording]
```

## Receive metadata

The existing relay broadcast channels now carry an owned RTP packet, application
delivery time and the latest RTCP Sender Report for its SSRC. Lobby forwarding
still uses the original packet and does not wait for frame assembly. Arrival
time is measured when `TrackRemote` delivers the packet, after WebRTC's own
interceptors and event queue; it is not the original UDP socket arrival time.

The publisher does not register WebRTC's receive jitterbuffer. MediaBridge orders
packets and assembles frames; lobby forwarding receives RTP without this extra
playout delay. Both local library overrides have been removed. The unmodified
WebRTC driver-to-remote-track event queue retains its library default (256 events
in 0.21.1). MediaBridge retains its independent 4096-packet cap. Queue diagnostics
remain available to detect overload; removing the jitterbuffer does not itself
prove that the driver event queue cannot overflow.

A publisher-side application interceptor explicitly delivers Sender Reports
after the standard RTCP processors. Subscriber-side PLI delivery keeps its
existing filter. Sender Reports are retained per SSRC and attached to subsequent
RTP packets, including reports received before the first media packet.

## Ingest and timing

MediaBridge extends counters, orders packets and emits compressed access units.
Audio uses a 50 ms reorder timeout and `hold_back = 3`. Video uses the external
recovery-deadline API; frame count cannot bypass pending recovery.
The async publisher schedules the earliest buffer deadline even if no further
packets arrive. Pure RTP padding participates in sequence continuity but is not
decoded. H.264 fragment state is reset per candidate, and an unfinished FU at a
frame boundary is rejected so it cannot contaminate the next access unit.

WebRTC's existing video NACK generator is configured for at most five requests per
missing packet at its default 100 ms interval. A pass-through application
interceptor at slot 6500 observes generated outgoing NACKs and normalized incoming
RTP without buffering, modifying packets or generating feedback. Its bounded state
is keyed by SSRC and wire sequence number. Repaired packets and requests outside
the generator's 512-packet receive window are removed; unbinding clears the stream.

For video, a complete successor identifies the recovery range. While an observed
missing packet still has NACK attempts remaining, recovery stays pending. After
the final observed request, the bridge waits three RTTs before advancing. When
there is no matching request (for example a gap outside the receive window), it
allows one 100 ms generator interval plus three RTTs from the successor's earliest
receipt. RTT uses the nominated ICE candidate pair's public stats, sampled once
per second by a video receive task while relay consumers exist; it is a transport
estimate, not per-packet repair RTT. Until measured, the fallback RTT is 100 ms.
NACK observations wake the publisher to recalculate deadlines. Audio remains
independent. An incomplete video frame without a complete successor has no recovery
expiry; storage remains bounded and the existing keyframe-request policy remains.

Playback starts using arrival-anchored RTP deltas. Sender Reports later correlate
audio and video on a common sender clock. Large forward corrections wait until
an allowed group boundary, then the importer receives a discontinuity marker.
While a video correction is deferred, the bridge requests a keyframe immediately
through the existing shared 200 ms PLI gate instead of waiting for the periodic
timer. Subsequent deferred delta frames retry through that gate until a keyframe
applies the correction. Valid delta frames keep flowing in the meantime.
RTP clock rates and channel counts come from negotiated media capabilities.

## H.264 admission and parameter sets

Video waits for an IDR at startup and after discontinuity, recovery expiry or decoding
failure. Keyframe requests use the existing shared PLI gate; the four-second live
timer and cache-protection checks remain active. Recovery expiry can request a
keyframe once a complete successor exists. Timestamp-reordered frames
older than the last admitted keyframe are not published.

SPS/PPS are retained from in-band Annex B units or SDP `sprop-parameter-sets`.
They are prefixed to admitted IDRs so `moq-mux` can initialize its AVC catalog and
container without `h264parse`. Non-IDR startup data can update the parameter cache
but is not published. The current cache keeps the latest SPS and PPS; arbitrary
multi-parameter-set switching is not implemented.

Video groups are opened by actual keyframes through `moq-mux`. No timer force
closes a video group. Opus groups retain the existing per-frame cut behavior.
Audio continues independently while video is waiting for recovery.

## Lifecycle and diagnostics

### A/V clock diagnostics

Enable only the clock logs with
`RUST_LOG=info,shig_server::sfu::relay::publisher::bridge::clock_diagnostics=debug`.
They observe existing calculations without changing timestamps, requesting
keyframes or changing group boundaries.

- `MediaBridge clock arrival anchor`: once per track's first admitted frame;
  records the fixed arrival offset, RTP clock rate and initial playback time.
- `MediaBridge clock sender report`: each newly encountered report, its acceptance,
  raw NTP/RTP pair, and sender-time projection before/after at the SAME reference
  RTP timestamp. Repeated copies attached to subsequent packets are suppressed.
- `MediaBridge clock sender timeline active`: when a track first uses the shared
  sender epoch instead of arrival fallback.
- `MediaBridge clock correction`: signed target-minus-continuation correction,
  actual output, and deferred/stepped/clamped flags. Phase changes log immediately;
  a continuing abnormal phase logs at most once per second.
- `MediaBridge clock A/V summary`: at most once per second while ingest drains,
  after both tracks have output. Includes report availability, last RTP/output
  times, sender-based targets, sample age and application assembly wait.

`sender_target_us` is signed and captured BEFORE nonnegative and monotonic clamps.
Negative corrections and blocked backwards movement therefore remain visible.
`mapping_error_us = output_us - sender_target_us` measures the local mapper's
deviation from its sender-based target. `av_mapping_skew_us` is audio's mapping
error minus video's mapping error; a positive value means the audio mapping is
farther ahead of its target. It is not the raw difference between the latest A/V
timestamps, since those frames can represent different capture instants. `None`
means the shared sender-time comparison is not yet available. Sample ages show
when this comparison includes old output. These logs do not establish lip sync
at the source or player, or prove that both sender reports use a common clock.

For example `av_mapping_skew_us=Some(1200000)` is 1.2 seconds of difference
between the two mapping errors. Correlate that line with `correction` and
`sender report` events for the same stream/SSRCs.

The same RelayActor owns startup, cancellation and restart. Readiness is reported
after track importers are reserved. Shutdown stops recording registration and
finishes both tracks while preserving the original publication error.
RTP broadcast lag or closure remains an explicit publication error.

Opt-in H.264 diagnostics retain raw RTP and assembled Annex B output with a
`after-media-bridge-before-moq` stage label. Timestamp, keyframe and continuity
metadata are written without constructing GStreamer samples on the native path.

## Validation and limits

Integration tests cover startup gating, SDP parameter sets, packet loss with
independent audio, attached Sender Report alignment, complete-successor recovery
and a late repair accepted beyond the former 50 ms timeout and frame-count limit.
A full publisher test generates H.264 RTP with `x264enc`, reorders packets across
a sequence rollover, reads video and Opus from a MoQ consumer, and stops/restarts
the publisher. GStreamer is used only to generate test input in that test.

The native path currently requires one stable audio SSRC and one distinct stable
video SSRC. SSRC or clock-domain changes require a restarted publisher. Both
tracks must be present; their Sender Reports must use a common sender clock for
accurate cross-track synchronization. Real browser/deployment behavior still
requires live validation.
