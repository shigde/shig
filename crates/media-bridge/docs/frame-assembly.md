# RTP Packet to Frame Assembly

```mermaid
flowchart LR
    P100["RTP packet 100"] --> B
    P101["RTP packet 101"] --> B
    P102["RTP packet 102"] --> B
    B["Receive buffer + H.264 depacketizer"] --> F["Compressed H.264 frame with metadata"]
```

## Input: `RtpMeta`

Metadata for one incoming RTP packet. The compressed payload bytes are supplied separately.

| Field | Rust type | Description |
|---|---|---|
| `received` | `Instant` | Local arrival time of the packet. |
| `time` | `MediaTime` | Media time derived from the RTP timestamp. |
| `seq_no` | `SeqNo` | Extended sequence number accounting for RTP sequence-number wraparound. |
| `header` | `rtp::header::Header` | Existing WebRTC stack's RTP header, including the marker bit and extensions. |
| `last_sender_info` | `Option<Arc<rtcp::sender_report::SenderReport>>` | Latest RTCP Sender Report for the stream, shared between packets, if available. |

## Output: `Depacketized`

An assembled frame containing compressed media bytes and metadata.

| Field | Rust type | Description |
|---|---|---|
| `time` | `MediaTime` | Media time of the frame. |
| `contiguous` | `bool` | Whether the frame continues from the previous output without a discontinuity. |
| `meta` | `Vec<RtpMeta>` | Metadata of the contributing RTP packets. |
| `data` | `Vec<u8>` | Assembled compressed frame bytes. |
| `codec_extra` | `CodecExtra` | Codec-specific metadata, such as the H.264 keyframe flag. |

### MediaBridge time and sequence types

`SeqNo(pub u64)` holds an already extended sequence number. `MediaTime` holds
`ticks: u64` (an already extended RTP timestamp) and `clock_rate: NonZeroU32`
(the negotiated ticks per second). Counter extension is provided separately by
`RtpCounterExtender`. Values belong to one RTP stream; audio and video timestamps are not
automatically synchronized or directly comparable across streams.

These input/output types are available in `src/frame.rs`. Packet insertion is
implemented in `src/buffer_rx.rs`, together with candidate detection and
frame-count-based, timeout-based and external-deadline-based extraction. RTT/NACK
deadline calculation is not integrated yet. The server uses this path for H.264/Opus.
The RTP header and sender report
reuse `rtc-rtp` and `rtc-rtcp` version 0.21.1, matching the server dependencies.

## Detecting frame candidates: `frame_candidates()`

The buffer scans packets in sequence order and starts a candidate at a codec
`head`. It extends that candidate only through consecutive sequence numbers with
the same media time. A codec `tail` closes it. A consecutive packet with a new
media time can also delimit the preceding candidate without a tail.

| Situation | Result |
|---|---|
| `head`, consecutive packets with the same media time, then `tail` | Record a candidate with `has_tail = true`. |
| Consecutive sequence number but a different media time | Record the preceding candidate with `has_tail = false`; consider the new packet independently. |
| Missing sequence number | Abandon the current scan range; only a later `head` can start another candidate. Stored packets remain available for late arrivals. |
| Tail fragment without a preceding head | Do not record a candidate for that fragment alone. |
| Multiple NAL heads within one frame | Keep the first head until a tail or timestamp boundary is reached. |
| Opus payload | Record one candidate per RTP payload because its codec head and tail are both true. |

`FrameCandidate` contains `sequence_range` (inclusive extended sequence numbers),
`time`, `first_received` (earliest packet arrival) and `has_tail`. Candidates are
rebuilt lazily after insertion changes the queue, including overflow eviction.
Inspection does not consume packets or change the processed cutoff. A candidate
describes packet boundaries; it does not prove codec validity or output readiness.
`pop()` and `pop_with_timeout()` handle frame extraction separately. External
recovery deadlines are handled by `pop_with_recovery()`.

## Emitting frames: `pop()`

`pop()` returns `Option<Result<Depacketized, PacketError>>`:

| Return value | Meaning |
|---|---|
| `None` | No candidate is available, or output is waiting across a sequence gap. |
| `Some(Ok(frame))` | The oldest eligible candidate was assembled and consumed. |
| `Some(Err(error))` | Depacketization failed; the failed candidate was consumed. |

A candidate directly following the processed sequence number is emitted without
frame-count waiting. If there is a gap, the buffer waits until at least
`hold_back` candidates are available. It then emits the oldest candidate with
`contiguous = false`, discarding preceding incomplete packets. Initial output
is considered contiguous, matching upstream behavior.

```text
hold_back = 3

Frame A emitted → B incomplete → C ready → wait
                              → D ready → wait
                              → E ready → emit C, contiguous = false
```

Payloads are passed to the codec depacketizer in sequence order. The result
contains compressed bytes, media time, packet metadata and codec metadata.
Consumed packets are removed, the processed cutoff advances, and later candidate
boundaries are retained without a full rescan. A depacketization error also
advances the cutoff; the following output flag describes packet-sequence
continuity, not decoder recovery or successful decoding of the previous frame.

`hold_back = 0` disables frame-count waiting and permits older packets. In the
current count-only mode, timestamp-delimited candidates without a tail are also
eligible. This does not guarantee that their encoded content is valid. No
timeout is applied by `pop()`. NACK requests are not implemented here; external
recovery deadlines are handled by `pop_with_recovery()`.

## Timeout-based output: `pop_with_timeout()`

`pop_with_timeout(now, timeout)` adds time-based waiting without changing the
count-only `pop()` API. The caller supplies the current monotonic time and a
duration; MediaBridge does not choose a default timeout or start a background timer.

| Situation | Timeout-mode behavior |
|---|---|
| Oldest frame is incomplete | Wait from its earliest retained packet arrival; discard it when its age reaches the timeout. |
| Candidate has no codec tail and was delimited only by a timestamp change | Wait until timeout, then discard it rather than emit it. |
| Complete candidate follows a gap | Emit when its own timeout or the `hold_back` candidate threshold is reached. |
| Complete candidate follows the previous output without a gap | Emit immediately. |
| Missing packets arrive before expiration | Re-evaluate the candidate; a completed contiguous frame can be emitted immediately. |

Expiration advances the processed cutoff and marks the next output
non-contiguous, even if its sequence number directly follows the discarded range.
Later frames retain their own arrival times and deadlines. A single call can
discard expired ranges and continue to the next candidate. At positive
`hold_back`, packets at or before the cutoff are rejected if they arrive later.

The caller should use `poll_timeout(timeout)` to schedule the next wakeup and
invoke `pop_with_timeout` again when it wakes or receives new packets. Without
these calls, no automatic expiration occurs. A past deadline means processing
is due now. Deadline arithmetic uses checked operations; an unrepresentable
deadline returns `None`.

These rules follow the copied str0m timeout path. External recovery deadlines use
the separate interface described below; RTT/NACK-dependent calculation is not
implemented yet.

## External recovery deadlines

`recovery_candidate()` returns the half-open sequence range preceding the next
tail-ended candidate, together with that candidate's earliest packet arrival.
The range may contain received packets: the caller's loss/NACK register decides
which are missing. An empty range may still require recovery accounting after a
frame has expired. Without a suitable candidate, this method returns `None`;
it does not itself provide a fallback deadline for an isolated incomplete frame.

The caller computes a deadline and invokes `pop_with_recovery(now, deadline)`:

| Situation | Behavior |
|---|---|
| `deadline = None` | Recovery is pending; no time-based permission to skip data. |
| Deadline is in the future | Keep waiting on incomplete data. |
| Deadline is reached | Discard an incomplete range, or allow an eligible complete candidate across a gap. |
| Missing packets complete a contiguous candidate | Emit immediately, even without a deadline. |
| Complete candidate follows a gap and `hold_back` is reached | Allow output without waiting for the deadline, matching upstream's count threshold. |

After discarding an expired range, the method returns `None` so the caller can
query the updated recovery candidate and calculate a fresh deadline. It does not
reuse that deadline to expire younger frames. After any consumed range, the
caller must re-evaluate recovery rather than reusing the previous deadline.

The deadline is supplied per call and is not stored. This prevents a hidden
mode switch: `pop()` remains count-only and `pop_with_timeout()` remains
timeout-based. Use the appropriate method consistently for the stream's policy.
The caller schedules its own wakeup at the recovery deadline; `poll_timeout()`
is only for the local timeout API. MediaBridge sends no NACKs and does not yet
calculate deadlines from RTT or retry status.

## Receiving packets: `push()`

`DepacketizingBuffer::push()` accepts packet metadata and payload bytes:

```rust
pub fn push(
    &mut self,
    meta: RtpMeta,
    data: impl Into<Arc<[u8]>>,
)
```

It performs the following steps:

1. **Discard old packets:** If `hold_back > 0`, discard packets whose sequence
   number is at or before the last processed sequence number.
2. **Detect duplicates:** Ignore a packet if its sequence number is already in
   the buffer.
3. **Insert in sequence order:** Store the packet according to its extended
   sequence number, regardless of arrival order.
4. **Record boundaries:** Ask the codec depacketizer for the packet's `head` and
   `tail` flags and store them with the packet.

The buffer holds at most 4,096 packets. When full, a new packet older than all
retained packets is discarded; otherwise, the oldest retained packet is removed
to make room.

### H.264 boundary flags

| Flag | Detection |
|---|---|
| `head` | For FU-A/FU-B fragments, check the fragment header's start bit. For other packets with at least two bytes, return `true`. Packets shorter than two bytes return `false`. |
| `tail` | Use the RTP header's marker bit. |

`head` alone does not mean that a new video frame starts here. A frame can contain
multiple NAL units. Frame grouping is handled later when the buffer is read.

For example, packets belonging to one fragmented H.264 NAL unit may arrive out
of order:

```text
Arrival order:  packet 102 → packet 100 → packet 101

After push():  [100: head] [101] [102: tail]
```

`push()` stores and orders packets; it does not emit an assembled frame.
`pop()` subsequently attempts to assemble and return a frame from the buffer.

## Inspecting the RTP marker bit in Wireshark

For an H.264 RTP stream, the marker bit identifies the last packet of a video
frame. In Wireshark, expand a packet's **Real-Time Transport Protocol** section.
The following is an illustrative example, not an actual capture:

```text
▼ Real-Time Transport Protocol
    Version: 2
    ...
    1... .... = Marker: True
    Payload type: DynamicRTP-Type-96 (96)
    Sequence number: 102
    Timestamp: 90000
```

Example packet sequence within one RTP stream:

| Sequence number | RTP timestamp | Marker | Meaning |
|---|---|---|---|
| 100 | 90000 | False | Packet belonging to frame A. |
| 101 | 90000 | False | Another packet belonging to frame A. |
| 102 | 90000 | True | Last packet of frame A. |
| 103 | 93000 | False | Packet belonging to frame B. |

To display only packets with the marker bit set, use this Wireshark display filter:

```wireshark
rtp.marker == 1
```

The field name is `rtp.marker`. This interpretation as the end of a video frame
applies to H.264; the meaning of the marker bit depends on the RTP payload format.
The H.264 FU end bit is separate: it ends a fragmented NAL unit, which need not
be the last NAL unit of the frame.

Reference: [Wireshark RTP display filter reference](https://www.wireshark.org/docs/dfref/r/rtp.html).

## NAL units: Network Abstraction Layer

NAL stands for **Network Abstraction Layer**. A NAL unit is a building block of
an H.264 bitstream: a header followed by data, such as compressed picture data
or decoder parameters (SPS/PPS). It is not simply an arbitrary transport segment.

A video frame can contain multiple NAL units. RTP can carry a complete NAL unit,
aggregate multiple NAL units in one packet, or split a large NAL unit across
multiple packets.

```text
Video frame
 ├─ NAL unit A → RTP packet 100
 └─ NAL unit B → RTP packets 101, 102, 103
```

## Assembling payloads: `depacketize()`

The receive buffer passes each candidate's payloads to `H264Depacketizer` in
sequence-number order. The depacketizer handles these cases:

| Payload format | Processing |
|---|---|
| Single NAL unit | Append the complete NAL unit to the output. |
| STAP-A | Extract the aggregated NAL units and append each to the output. |
| FU-A | Accumulate fragments; reconstruct and append the NAL unit when its FU end bit is set. |

```text
Packet 100: FU start + data A → fragment buffer: A
Packet 101:            data B → fragment buffer: A+B
Packet 102: FU end   + data C → output: start code + reconstructed NAL header + A+B+C
```

The depacketizer also identifies IDR NAL units and records the keyframe flag in
`codec_extra`. The receive buffer builds `Depacketized` from the compressed
output bytes, media time and contributing packet metadata. This step neither
decodes video nor creates MoQ groups.

## Annex B start codes

Annex B is an H.264 byte-stream format. A start code marks the beginning of a
NAL unit, allowing a reader to find the boundaries between consecutive NAL units.
Start codes use `00 00 01` or `00 00 00 01`; the copied H.264 depacketizer's default
output uses the four-byte form:

```text
00 00 00 01 | NAL header | NAL data
00 00 00 01 | NAL header | NAL data
```

A start code does not identify a keyframe, a complete video frame or a MoQ group.
It separates NAL units in the byte stream. The depacketizer adds these codes when
producing Annex B output from RTP payloads. With `is_avc = true`, it instead writes
a four-byte NAL length prefix before each NAL unit.

```text
ARRIVAL OF RTP PACKETS
────────────────────────────────────────────────────────
Packet 100: [complete NAL A]          Timestamp 90000
Packet 101: [start of NAL B]          Timestamp 90000
Packet 102: [middle of NAL B]         Timestamp 90000
Packet 103: [end of NAL B]            Timestamp 90000
                                     Marker = true
                         │
                         ▼
RECEIVE BUFFER
────────────────────────────────────────────────────────
[100] [101] [102] [103]

Same timestamp, no sequence-number gaps,
frame end identified by the marker bit.
                         │
                         ▼
H.264 DEPACKETIZER
────────────────────────────────────────────────────────
Packet 100               → retain complete NAL A
Packets 101 + 102 + 103   → reconstruct NAL B
                         │
                         ▼
OUTPUT: ONE COMPRESSED FRAME
────────────────────────────────────────────────────────
[start code][NAL A][start code][NAL B]
```

## Extending RTP counters

`RtpCounterExtender::new(clock_rate)` creates counter state for one RTP stream.
`extend(&header)` returns `Option<(SeqNo, MediaTime)>`, leaving the wire header
unchanged. The first accepted packet starts with its raw counter values.
Subsequent packets are assigned to the nearest inferred wraparound cycle.

```text
Arrival order        Extended sequence number
65534                65534
    0                65536
65535 (late)         65535
    1                65537
```

Sequence numbers use a 16-bit wire counter; timestamps use an independent 32-bit
counter. The state tracks the highest extended value of each, so a late packet
receives its older value without moving the reference backwards. Packets of the
same frame retain the same media time. The configured clock rate is retained in
`MediaTime`; extending counters does not synchronize audio and video clocks.

The caller uses these values when constructing `RtpMeta` and then calls `push()`.
Keep one extender per SSRC and create a fresh instance on restart or clock-rate
change. Normalize retransmissions to the original media stream before extension.
This component is not SRTP's rollover state and performs no decryption.

Nearest-cycle inference requires displacement below half a counter's range;
long pauses, multiple unseen wraps and restarts cannot be inferred reliably.
If a late packet would belong before the initial unsigned epoch (for example,
sequence 65535 after initialization at 0), `extend()` returns `None` without
changing state. The same applies to an unrepresentable next epoch. Callers must
handle that rejection rather than treating the raw helper's wrapped `u64` value
as a new maximum.

## Correlating RTP time with sender time

Audio and video have independent RTP origins and clock rates. Their raw RTP
values cannot be compared directly. An RTCP Sender Report supplies a pair:

```text
This stream's RTP timestamp ↔ sender's NTP timestamp
```

`SenderClock::new(ssrc, clock_rate)` creates one correlation state per stream.
`observe(&report, reference_media_time)` selects the report's RTP cycle using a
nearby extended packet time. `map(media_time)` applies:

```text
sender time = report's NTP time
            + (frame's extended RTP ticks − report's extended RTP ticks)
              / negotiated clock rate
```

| Stream | RTP value at sender time 100 s | RTP value 0.5 s later | Mapped sender time |
|---|---|---|---|
| Audio, 48 kHz | 123456 | 147456 | 100.5 s |
| Video, 90 kHz | 987654321 | 987699321 | 100.5 s |

`SenderTime` contains signed microseconds within the sender's current NTP era.
The signed representation supports media preceding a report. Conversion uses
integer arithmetic, including NTP's fractional seconds. No local arrival time
is substituted into this mapping.

The report must belong to the configured SSRC and the reference must use the
configured rate. Zero-NTP, stale/duplicate and exactly half-cycle-ambiguous
reports are ignored. The RTP reference must be less than half a timestamp cycle
away from the report. A fresh clock is required on restart, clock discontinuity
or NTP-era change. Reports from distinct streams are comparable only if their
senders use a common clock.

Before the first accepted report, `map()` returns `None`. A newer report may
change the correlation; this component does not clamp or smooth the result.
Choosing a shared playback origin and startup/transition behavior is handled by
`PlaybackClock`, described below. Sender-clock drift estimation is not implemented.
The H.264/Opus server path now uses these components; see the server integration section below.

## Shared playback timeline

`PlaybackClock::new(streams)` configures related SSRCs and their clock rates.
It adapts the timeline logic from MoQ's WebRTC ingest clock. `observe()` accepts
sender reports through `SenderClock`. `map()` receives an SSRC, the frame's
earliest packet arrival, extended media time and an `opens_group` flag.

| Stage | Time reference |
|---|---|
| Startup without all sender reports | The first frame establishes the session origin. Each track's first packet arrival establishes its offset relative to that origin. |
| Later frames before sender-clock transition | Advance according to that track's RTP-time deltas; later arrival jitter does not move its anchor. |
| Every configured track has media and a valid report | Select one sender-clock epoch so no track needs to rewind its previous output. |
| Sender-clock playback | Use RTCP-derived sender time relative to the common epoch, clamped against prior output. |

A track first processed later may have arrived earlier than the session origin.
The signed arrival offset preserves that lead; negative playback values are
clamped to zero. Sender reports can subsequently correct the approximate
arrival-based alignment. All participating senders must use a common clock.

### Timeline steps and group boundaries

A correction that moves a track more than 20 ms ahead of where its previous
output would naturally continue is treated as a step, following the source code.

| `opens_group` | Result when a large forward correction is needed |
|---|---|
| `false` | Continue the existing track timeline; return `deferred = true`. |
| `true` | Apply the corrected timestamp; return `stepped = true`. |

`MappedTime` contains `timestamp_us`, `stepped` and `deferred`. These are only
values and signals: MediaBridge does not open, close or force-close MoQ groups.
The caller must supply a valid boundary (for example, a video keyframe) and
handle any required discontinuity. Small corrections apply without a step flag.
Backward corrections and reordered inputs cannot rewind output; the timestamp
is at least the previous value plus one microsecond, saturating at `u64::MAX`.
The clock does not decide whether such frames should be admitted or dropped.

The configured stream set is fixed. An inactive track without media/reports
keeps the session on arrival-based timing; a single track also stays on that
rebased RTP timeline because there is no cross-track alignment to correct.
Unknown SSRCs, clock-rate mismatches and unrepresentable media times return
`None` without changing state. Use a fresh clock for a changed stream set or
restarted clock domain.

## Server integration

The server now connects H.264/Opus RTP input to MediaBridge and passes compressed
frames directly into `moq-mux`. It schedules a 50 ms reorder timeout, maps shared
playback time and delivers RTCP Sender Reports to the application. Other video
codecs retain GStreamer. Adaptive RTT/NACK recovery deadlines are not connected;
NACK generation remains in the existing WebRTC interceptors.

Pure RTP padding is tracked for sequence continuity without being decoded.
At each frame candidate, H.264 fragment state is reset, and an unfinished FU at
the frame boundary fails finalization rather than leaking into the next frame.
See [MediaBridge Server Integration](../../../doc/architecture/media-bridge.md)
for admission, parameter sets, lifecycle, diagnostics and deployment limitations.
