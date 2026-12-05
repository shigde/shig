// Adapted from str0m 0.26.0, src/packet/buffer_rx.rs. See UPSTREAM.md and LICENSE files.

use std::{
    collections::VecDeque,
    ops::{Range, RangeInclusive},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{CodecExtra, Depacketized, Depacketizer, MediaTime, PacketError, RtpMeta, SeqNo};

// Match the upstream bound, including incomplete frames.
const MAX_BUFFERED_PACKETS: usize = 4096;

#[derive(Debug)]
struct Entry {
    meta: RtpMeta,
    data: Arc<[u8]>,
    head: bool,
    tail: bool,
}

/// A contiguous packet range identified as a possible frame or audio packet.
///
/// This describes packet boundaries only, not codec validity or output readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameCandidate {
    /// Inclusive extended sequence-number range.
    pub sequence_range: RangeInclusive<SeqNo>,
    /// Shared media time of the packets in this candidate.
    pub time: MediaTime,
    /// Earliest local arrival time among the candidate's packets.
    pub first_received: Instant,
    /// Whether the last packet has the codec's tail flag.
    ///
    /// False means a consecutive packet with a different media time delimited
    /// this candidate. For H.264 the tail flag is the RTP marker bit; for Opus
    /// it is always true, regardless of that bit.
    pub has_tail: bool,
}

#[derive(Clone, Copy)]
enum WaitPolicy {
    Count,
    Timeout {
        now: Instant,
        timeout: Duration,
    },
    Recovery {
        now: Instant,
        deadline: Option<Instant>,
    },
}

impl WaitPolicy {
    fn allows_progress(self, received: Instant) -> bool {
        match self {
            Self::Count => false,
            Self::Timeout { now, timeout } => now
                .checked_duration_since(received)
                .is_some_and(|age| age >= timeout),
            Self::Recovery { now, deadline } => deadline.is_some_and(|at| now >= at),
        }
    }
}

/// Receives and orders RTP payloads for one stream using one codec depacketizer.
///
/// Implements insertion, candidate detection and count- or timeout-based output.
/// Supports caller-supplied recovery deadlines. Supply already extended
/// sequence numbers and timestamps from a single stream and clock domain.
#[derive(Debug)]
pub struct DepacketizingBuffer<D: Depacketizer> {
    depack: D,
    hold_back: usize,
    queue: VecDeque<Entry>,
    candidates: Vec<FrameCandidate>,
    candidates_dirty: bool,
    last_processed: Option<SeqNo>,
    last_expired: bool,
}

impl<D: Depacketizer> DepacketizingBuffer<D> {
    /// Creates a buffer with frame-count-based waiting.
    ///
    /// As upstream, `hold_back == 0` allows packets at or before the processed
    /// cutoff. A candidate following a gap waits until at least `hold_back`
    /// candidates are available. A contiguous candidate is emitted immediately.
    pub fn new(depack: D, hold_back: usize) -> Self {
        Self {
            depack,
            hold_back,
            queue: VecDeque::new(),
            candidates: Vec::new(),
            candidates_dirty: false,
            last_processed: None,
            last_expired: false,
        }
    }

    /// Inserts a payload in extended sequence-number order, ignoring duplicates.
    ///
    /// At capacity, retain the newest 4,096 packets by sequence number. This
    /// method does not assemble frames or request missing packets.
    pub fn push(&mut self, meta: RtpMeta, data: impl Into<Arc<[u8]>>) {
        self.push_entry(meta, data.into(), false);
    }

    /// Records a pure RTP padding packet for sequence continuity, not media output.
    pub fn push_padding(&mut self, meta: RtpMeta) {
        self.push_entry(meta, Arc::from([]), true);
    }

    fn push_entry(&mut self, meta: RtpMeta, data: Arc<[u8]>, padding: bool) {
        if self.hold_back > 0 && self.last_processed.is_some_and(|last| meta.seq_no <= last) {
            return;
        }

        let Err(mut index) = self
            .queue
            .binary_search_by_key(&meta.seq_no, |entry| entry.meta.seq_no)
        else {
            return;
        };

        if self.queue.len() == MAX_BUFFERED_PACKETS {
            if index == 0 {
                return;
            }
            self.queue.pop_front();
            index -= 1;
        }

        let head = !padding && self.depack.is_partition_head(&data);
        let tail = !padding && self.depack.is_partition_tail(meta.header.marker, &data);
        self.queue.insert(
            index,
            Entry {
                meta,
                data,
                head,
                tail,
            },
        );
        self.candidates_dirty = true;
    }

    /// Returns candidates in sequence order, rebuilding boundaries after insertion.
    ///
    /// This does not consume packets or apply waiting/timeout decisions. A media
    /// time change delimits the preceding candidate only without a sequence gap.
    pub fn frame_candidates(&mut self) -> &[FrameCandidate] {
        if !self.candidates_dirty {
            return &self.candidates;
        }
        self.candidates_dirty = false;
        self.candidates.clear();

        let mut start: Option<usize> = None;
        let mut first_received = None;

        for (index, entry) in self.queue.iter().enumerate() {
            if entry.data.is_empty() && !entry.head && !entry.tail {
                if start.is_some()
                    && self.queue[index - 1].meta.seq_no.0.checked_add(1)
                        != Some(entry.meta.seq_no.0)
                {
                    start = None;
                    first_received = None;
                }
                continue;
            }
            if let Some(first) = start {
                let previous = &self.queue[index - 1];
                let consecutive =
                    previous.meta.seq_no.0.checked_add(1) == Some(entry.meta.seq_no.0);
                let same_time = self.queue[first].meta.time == entry.meta.time;

                if consecutive && !same_time {
                    self.candidates.push(FrameCandidate {
                        sequence_range: self.queue[first].meta.seq_no..=previous.meta.seq_no,
                        time: self.queue[first].meta.time,
                        first_received: first_received.expect("candidate has an arrival time"),
                        has_tail: false,
                    });
                }
                if !consecutive || !same_time {
                    start = None;
                    first_received = None;
                }
            }

            if start.is_none() && entry.head {
                start = Some(index);
                first_received = Some(entry.meta.received);
            }

            let Some(first) = start else {
                continue;
            };
            let received = first_received
                .expect("candidate has an arrival time")
                .min(entry.meta.received);
            first_received = Some(received);
            if entry.tail {
                self.candidates.push(FrameCandidate {
                    sequence_range: self.queue[first].meta.seq_no..=entry.meta.seq_no,
                    time: self.queue[first].meta.time,
                    first_received: received,
                    has_tail: true,
                });
                start = None;
                first_received = None;
            }
        }

        &self.candidates
    }

    /// Assembles and consumes the oldest eligible candidate.
    ///
    /// Returns `None` if no candidate exists or a sequence gap is still being
    /// held back. At the frame-count threshold, preceding incomplete packets
    /// are discarded and output is marked non-contiguous. The first candidate
    /// is considered contiguous, matching upstream's initial-output behavior.
    ///
    /// A depacketization error consumes the failed range and advances the
    /// processed cutoff, matching upstream. Timestamp-delimited candidates
    /// without a tail are eligible in this count-only mode; timed modes discard
    /// them after their waiting deadline.
    pub fn pop(&mut self) -> Option<Result<Depacketized, PacketError>> {
        self.pop_inner(WaitPolicy::Count)
    }

    /// Attempts output with a timeout measured from each frame's earliest packet.
    ///
    /// Incomplete frames and candidates without a codec tail must expire before
    /// later frames can proceed. A complete candidate following a gap becomes
    /// eligible when either its timeout or the frame-count threshold is reached.
    /// Call again on new packets or at `poll_timeout(timeout)`; no timer is spawned.
    pub fn pop_with_timeout(
        &mut self,
        now: Instant,
        timeout: Duration,
    ) -> Option<Result<Depacketized, PacketError>> {
        self.pop_inner(WaitPolicy::Timeout { now, timeout })
    }

    /// Identifies the sequence range preceding the next tail-ended candidate.
    ///
    /// The range is half-open and may include received packets; the caller's
    /// loss/NACK register must identify which packets are actually missing.
    /// The arrival time belongs to that candidate and can anchor a fallback
    /// deadline. An empty range can represent recovery after frame expiration.
    /// This does not send NACKs or calculate RTT-dependent waiting times.
    pub fn recovery_candidate(&mut self) -> Option<(Range<SeqNo>, Instant)> {
        self.frame_candidates();
        let candidate = self
            .candidates
            .iter()
            .find(|candidate| candidate.has_tail)?;
        let start = *candidate.sequence_range.start();
        if self.queue.front()?.meta.seq_no == start && self.follows_last(start) {
            return None;
        }
        let first = match self.last_processed {
            Some(last) => SeqNo(last.0.checked_add(1)?),
            None => self.queue.front()?.meta.seq_no,
        };
        Some((first..start, candidate.first_received))
    }

    /// Attempts output using an external recovery deadline instead of a timeout.
    ///
    /// `None` means recovery is pending, not disabled. Complete contiguous frames
    /// still emit immediately; gaps can also progress at the frame-count limit,
    /// as upstream. Incomplete frames must wait for an actual deadline.
    ///
    /// After expiration this returns `None` so the caller can recalculate the
    /// deadline for the next recovery candidate. After any consumed range, query
    /// `recovery_candidate()` again rather than reusing a previous deadline.
    /// The caller owns the timer and must wake at the supplied deadline.
    pub fn pop_with_recovery(
        &mut self,
        now: Instant,
        deadline: Option<Instant>,
    ) -> Option<Result<Depacketized, PacketError>> {
        self.pop_inner(WaitPolicy::Recovery { now, deadline })
    }

    /// Returns the next waiting deadline, or `None` when no timed wait is needed.
    ///
    /// A past deadline means the caller should invoke `pop_with_timeout` now.
    /// Overflowing `Instant` arithmetic returns `None`, matching upstream.
    pub fn poll_timeout(&mut self, timeout: Duration) -> Option<Instant> {
        self.frame_candidates();
        if let Some((_, received)) = self.first_incomplete_frame() {
            return received.checked_add(timeout);
        }
        let candidate = self.candidates.first()?;
        let contiguous = self.follows_last(*candidate.sequence_range.start());
        if !candidate.has_tail || (!contiguous && self.candidates.len() < self.hold_back) {
            return candidate.first_received.checked_add(timeout);
        }
        None
    }

    fn first_incomplete_frame(&self) -> Option<(usize, Instant)> {
        let next_complete = self
            .candidates
            .first()
            .map_or(self.queue.len(), |candidate| {
                self.queue
                    .binary_search_by_key(candidate.sequence_range.start(), |entry| {
                        entry.meta.seq_no
                    })
                    .expect("candidate starts in queue")
            });
        let first_media = self
            .queue
            .iter()
            .position(|entry| !entry.data.is_empty() || entry.head || entry.tail)?;
        if first_media >= next_complete {
            return None;
        }
        let time = self.queue[first_media].meta.time;
        let end = (first_media + 1..next_complete)
            .find(|&index| self.queue[index].meta.time != time)
            .unwrap_or(next_complete);
        let received = self
            .queue
            .range(first_media..end)
            .map(|entry| entry.meta.received)
            .min()?;
        Some((end, received))
    }

    fn follows_last(&self, first: SeqNo) -> bool {
        if self.last_expired {
            return false;
        }
        let Some(last) = self.last_processed else {
            return true;
        };
        let mut expected = last.0.checked_add(1);
        for entry in self
            .queue
            .iter()
            .take_while(|entry| entry.meta.seq_no < first)
        {
            if expected != Some(entry.meta.seq_no.0)
                || !entry.data.is_empty()
                || entry.head
                || entry.tail
            {
                return false;
            }
            expected = entry.meta.seq_no.0.checked_add(1);
        }
        expected == Some(first.0)
    }

    fn discard_expired(&mut self, end: usize) {
        self.last_processed = Some(self.queue[end - 1].meta.seq_no);
        self.last_expired = true;
        self.queue.drain(..end);
        self.candidates_dirty = true;
    }

    fn pop_inner(&mut self, policy: WaitPolicy) -> Option<Result<Depacketized, PacketError>> {
        if !matches!(policy, WaitPolicy::Count) {
            loop {
                self.frame_candidates();
                let incomplete = self.first_incomplete_frame().or_else(|| {
                    let candidate = self.candidates.first()?;
                    if candidate.has_tail {
                        return None;
                    }
                    let stop = self
                        .queue
                        .binary_search_by_key(candidate.sequence_range.end(), |entry| {
                            entry.meta.seq_no
                        })
                        .expect("candidate ends in queue");
                    Some((stop + 1, candidate.first_received))
                });
                let Some((end, received)) = incomplete else {
                    break;
                };
                if !policy.allows_progress(received) {
                    return None;
                }
                self.discard_expired(end);
                if matches!(policy, WaitPolicy::Recovery { .. }) {
                    // The supplied deadline belongs to this recovery step only.
                    return None;
                }
            }
        }

        let candidate = self.frame_candidates().first()?.clone();
        let first_seq = *candidate.sequence_range.start();
        let last_seq = *candidate.sequence_range.end();
        let contiguous = self.follows_last(first_seq);
        let timed_out = policy.allows_progress(candidate.first_received);
        if !contiguous && self.candidates.len() < self.hold_back && !timed_out {
            return None;
        }

        let start = self
            .queue
            .binary_search_by_key(&first_seq, |entry| entry.meta.seq_no)
            .expect("candidate starts in queue");
        let stop = self
            .queue
            .binary_search_by_key(&last_seq, |entry| entry.meta.seq_no)
            .expect("candidate ends in queue");
        let payload_size = self
            .queue
            .range(start..=stop)
            .map(|entry| entry.data.len())
            .sum();
        let mut data = self
            .depack
            .out_size_hint(payload_size)
            .map(Vec::with_capacity)
            .unwrap_or_default();
        let mut codec_extra = CodecExtra::None;
        let mut meta = Vec::with_capacity(stop - start + 1);
        self.depack.reset_frame();
        let result = (|| {
            for entry in self.queue.range(start..=stop) {
                if !entry.data.is_empty() || entry.head || entry.tail {
                    self.depack
                        .depacketize(&entry.data, &mut data, &mut codec_extra)?;
                }
                meta.push(entry.meta.clone());
            }
            self.depack.finish_frame()?;
            Ok(Depacketized {
                time: candidate.time,
                contiguous,
                meta,
                data,
                codec_extra,
            })
        })();

        // Ranges use sequence numbers, so later candidates remain valid without
        // shifting queue indices or rebuilding their boundaries.
        self.queue.drain(..=stop);
        self.candidates.remove(0);
        self.last_processed = Some(last_seq);
        self.last_expired = false;
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU32, time::Instant};

    use crate::{H264Depacketizer, MediaTime, OpusDepacketizer};

    use super::*;

    fn meta(seq: u64) -> RtpMeta {
        RtpMeta {
            received: Instant::now(),
            time: MediaTime {
                ticks: 90_000,
                clock_rate: NonZeroU32::new(90_000).unwrap(),
            },
            seq_no: SeqNo(seq),
            header: rtp::header::Header {
                sequence_number: seq as u16,
                timestamp: 90_000,
                ..Default::default()
            },
            last_sender_info: None,
        }
    }

    fn sequences<D: Depacketizer>(buffer: &DepacketizingBuffer<D>) -> Vec<u64> {
        buffer
            .queue
            .iter()
            .map(|entry| entry.meta.seq_no.0)
            .collect()
    }

    #[test]
    fn orders_extended_sequence_numbers_across_wire_wraparound() {
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 3);
        for seq in [65_536, 65_534, 65_537, 65_535] {
            buffer.push(meta(seq), vec![seq as u8]);
        }
        assert_eq!(sequences(&buffer), [65_534, 65_535, 65_536, 65_537]);
        assert_eq!(buffer.queue[2].meta.header.sequence_number, 0);
    }

    #[test]
    fn duplicate_does_not_replace_original_payload_or_metadata() {
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 3);
        let original = meta(100);
        let received = original.received;
        buffer.push(original, vec![1, 2]);
        buffer.push(meta(100), vec![3, 4]);
        assert_eq!(sequences(&buffer), [100]);
        assert_eq!(&*buffer.queue[0].data, &[1, 2]);
        assert_eq!(buffer.queue[0].meta.received, received);
    }

    #[test]
    fn processed_cutoff_rejects_old_packets_except_in_zero_hold_back_mode() {
        for hold_back in [0, 3] {
            let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, hold_back);
            buffer.last_processed = Some(SeqNo(100));
            for seq in [99, 100, 101] {
                buffer.push(meta(seq), vec![1]);
            }
            let expected = if hold_back == 0 {
                vec![99, 100, 101]
            } else {
                vec![101]
            };
            assert_eq!(sequences(&buffer), expected);
        }
    }

    #[test]
    fn capacity_retains_newest_packets_and_preserves_order() {
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 3);
        for seq in 1..=MAX_BUFFERED_PACKETS as u64 {
            buffer.push(meta(seq * 2), vec![1]);
        }
        // An older incoming packet must not evict anything.
        buffer.push(meta(1), vec![2]);
        assert_eq!(buffer.queue.len(), MAX_BUFFERED_PACKETS);
        assert_eq!(buffer.queue.front().unwrap().meta.seq_no, SeqNo(2));
        // Inserting within the full buffer evicts the oldest retained packet.
        buffer.push(meta(5), vec![3]);
        assert_eq!(buffer.queue.len(), MAX_BUFFERED_PACKETS);
        assert_eq!(&sequences(&buffer)[..3], &[4, 5, 6]);
        // Appending a newer packet also evicts the oldest retained packet.
        buffer.push(meta(9000), vec![4]);
        assert_eq!(buffer.queue.len(), MAX_BUFFERED_PACKETS);
        let seqs = sequences(&buffer);
        assert_eq!(seqs[0], 5);
        assert_eq!(seqs.last(), Some(&9000));
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn records_h264_fragment_boundaries_using_start_and_rtp_marker() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(meta(100), vec![0x7c, 0x85, 1]);
        // FU end alone is not an RTP frame tail.
        buffer.push(meta(101), vec![0x7c, 0x45, 2]);
        let mut last = meta(102);
        last.header.marker = true;
        buffer.push(last, vec![0x61, 3]);
        let flags: Vec<_> = buffer
            .queue
            .iter()
            .map(|entry| (entry.head, entry.tail))
            .collect();
        assert_eq!(flags, [(true, false), (false, false), (true, true)]);
    }

    #[test]
    fn opus_packets_are_complete_partitions_without_marker() {
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 3);
        buffer.push(meta(100), vec![1]);
        let entry = &buffer.queue[0];
        assert!(!entry.meta.header.marker);
        assert!(entry.head && entry.tail);
    }

    fn video_meta(seq: u64, ticks: u64, marker: bool) -> RtpMeta {
        let mut meta = meta(seq);
        meta.time.ticks = ticks;
        meta.header.timestamp = ticks as u32;
        meta.header.marker = marker;
        meta
    }

    #[test]
    fn late_fragment_completes_candidate_and_preserves_earliest_arrival() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        let tail = video_meta(102, 90_000, true);
        let earliest = tail.received;
        buffer.push(tail, vec![0x7c, 0x45, 3]);
        buffer.push(video_meta(100, 90_000, false), vec![0x7c, 0x85, 1]);
        assert!(buffer.frame_candidates().is_empty());
        buffer.push(video_meta(101, 90_000, false), vec![0x7c, 0x05, 2]);
        let candidates = buffer.frame_candidates();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].sequence_range, SeqNo(100)..=SeqNo(102));
        assert_eq!(candidates[0].first_received, earliest);
        assert!(candidates[0].has_tail);
    }

    #[test]
    fn multiple_nal_starts_with_same_timestamp_form_one_candidate() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(video_meta(100, 90_000, false), vec![0x67, 1]);
        buffer.push(video_meta(101, 90_000, false), vec![0x68, 2]);
        assert!(buffer.frame_candidates().is_empty());
        buffer.push(video_meta(102, 90_000, true), vec![0x65, 3]);
        let snapshot = buffer.frame_candidates().to_vec();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].sequence_range, SeqNo(100)..=SeqNo(102));
        assert_eq!(buffer.frame_candidates(), snapshot);
        assert_eq!(buffer.queue.len(), 3);
    }

    #[test]
    fn timestamp_change_without_gap_delimits_markerless_candidate() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(video_meta(100, 90_000, false), vec![0x61, 1]);
        buffer.push(video_meta(101, 90_000, false), vec![0x61, 2]);
        assert!(buffer.frame_candidates().is_empty());
        buffer.push(video_meta(102, 93_000, true), vec![0x61, 3]);
        let candidates = buffer.frame_candidates();
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].sequence_range, SeqNo(100)..=SeqNo(101));
        assert!(!candidates[0].has_tail);
        assert_eq!(candidates[1].sequence_range, SeqNo(102)..=SeqNo(102));
        assert!(candidates[1].has_tail);
    }

    #[test]
    fn timestamp_change_across_gap_does_not_close_incomplete_candidate() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(video_meta(100, 90_000, false), vec![0x61, 1]);
        buffer.push(video_meta(102, 93_000, true), vec![0x61, 2]);
        let candidates = buffer.frame_candidates();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].sequence_range, SeqNo(102)..=SeqNo(102));
    }

    #[test]
    fn orphan_fragment_tail_is_not_a_candidate() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(video_meta(100, 90_000, true), vec![0x7c, 0x45, 1]);
        assert!(buffer.frame_candidates().is_empty());
    }

    #[test]
    fn each_opus_packet_is_a_separate_candidate_even_with_same_timestamp() {
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 3);
        buffer.push(meta(100), vec![1]);
        buffer.push(meta(101), vec![2]);
        let candidates = buffer.frame_candidates();
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].sequence_range, SeqNo(100)..=SeqNo(100));
        assert_eq!(candidates[1].sequence_range, SeqNo(101)..=SeqNo(101));
        assert!(candidates.iter().all(|candidate| candidate.has_tail));
    }

    #[test]
    fn overflow_rebuild_does_not_keep_evicted_fragment_start() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(video_meta(1, 90_000, false), vec![0x7c, 0x85, 1]);
        buffer.push(video_meta(2, 90_000, true), vec![0x7c, 0x45, 2]);
        assert_eq!(buffer.frame_candidates().len(), 1);
        for seq in 3..=MAX_BUFFERED_PACKETS as u64 + 1 {
            buffer.push(video_meta(seq, 93_000, false), vec![0x7c, 0x05, 3]);
        }
        assert!(buffer.frame_candidates().is_empty());
    }

    #[test]
    fn pop_reconstructs_fragmented_idr_with_metadata() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(video_meta(102, 90_000, true), vec![0x7c, 0x45, 3]);
        buffer.push(video_meta(100, 90_000, false), vec![0x7c, 0x85, 1]);
        assert!(buffer.pop().is_none());
        buffer.push(video_meta(101, 90_000, false), vec![0x7c, 0x05, 2]);
        let frame = buffer.pop().unwrap().unwrap();
        assert_eq!(frame.data, [0, 0, 0, 1, 0x65, 1, 2, 3]);
        assert_eq!(
            frame
                .meta
                .iter()
                .map(|meta| meta.seq_no.0)
                .collect::<Vec<_>>(),
            [100, 101, 102]
        );
        assert_eq!(frame.time.ticks, 90_000);
        assert_eq!(
            frame.codec_extra,
            CodecExtra::H264(crate::H264CodecExtra { is_keyframe: true })
        );
        assert!(frame.contiguous);
        assert!(buffer.queue.is_empty());
        assert!(buffer.pop().is_none());
    }

    #[test]
    fn pop_keeps_later_candidates_and_rejects_processed_packets() {
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 3);
        for seq in [100, 101, 102] {
            buffer.push(meta(seq), vec![seq as u8]);
        }
        for seq in [100, 101, 102] {
            let frame = buffer.pop().unwrap().unwrap();
            assert_eq!(frame.data, [seq as u8]);
            assert!(frame.contiguous);
            assert!(!buffer.candidates_dirty);
            buffer.push(meta(seq), vec![0]);
        }
        assert!(buffer.pop().is_none());
    }

    #[test]
    fn pop_waits_for_gap_then_emits_oldest_at_hold_back_threshold() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(video_meta(100, 90_000, true), vec![0x61, 1]);
        buffer.pop().unwrap().unwrap();
        // Frame B starts at 101, but its remaining fragments are missing.
        buffer.push(video_meta(101, 93_000, false), vec![0x7c, 0x81, 2]);
        for (seq, ticks) in [(104, 96_000), (105, 99_000)] {
            buffer.push(video_meta(seq, ticks, true), vec![0x61, 3]);
            assert!(buffer.pop().is_none());
        }
        buffer.push(video_meta(106, 102_000, true), vec![0x61, 4]);
        let frame = buffer.pop().unwrap().unwrap();
        assert_eq!(frame.meta[0].seq_no, SeqNo(104));
        assert!(!frame.contiguous);
        assert_eq!(sequences(&buffer), [105, 106]);
        assert!(buffer.pop().unwrap().unwrap().contiguous);
    }

    #[test]
    fn late_missing_frame_restores_contiguous_output_before_threshold() {
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 3);
        buffer.push(meta(100), vec![1]);
        buffer.pop().unwrap().unwrap();
        buffer.push(meta(102), vec![3]);
        assert!(buffer.pop().is_none());
        buffer.push(meta(101), vec![2]);
        assert_eq!(buffer.pop().unwrap().unwrap().data, [2]);
        let next = buffer.pop().unwrap().unwrap();
        assert_eq!(next.data, [3]);
        assert!(next.contiguous);
    }

    #[test]
    fn pop_consumes_bad_candidate_and_advances_to_next() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(video_meta(100, 90_000, true), vec![0xff, 0]);
        buffer.push(video_meta(101, 93_000, true), vec![0x61, 7]);
        assert!(matches!(
            buffer.pop(),
            Some(Err(PacketError::NaluTypeIsNotHandled(31)))
        ));
        let next = buffer.pop().unwrap().unwrap();
        assert_eq!(next.data, [0, 0, 0, 1, 0x61, 7]);
        assert!(buffer.queue.is_empty());
    }

    #[test]
    fn count_mode_emits_timestamp_delimited_candidate_without_marker() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(video_meta(100, 90_000, false), vec![0x61, 1]);
        buffer.push(video_meta(101, 93_000, true), vec![0x61, 2]);
        let first = buffer.pop().unwrap().unwrap();
        assert_eq!(first.meta[0].seq_no, SeqNo(100));
        assert_eq!(first.data, [0, 0, 0, 1, 0x61, 1]);
        assert_eq!(buffer.pop().unwrap().unwrap().meta[0].seq_no, SeqNo(101));
    }

    #[test]
    fn zero_hold_back_emits_gap_and_older_packet_without_waiting() {
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 0);
        buffer.push(meta(100), vec![1]);
        assert!(buffer.pop().unwrap().unwrap().contiguous);
        buffer.push(meta(102), vec![3]);
        assert!(!buffer.pop().unwrap().unwrap().contiguous);
        buffer.push(meta(101), vec![2]);
        let older = buffer.pop().unwrap().unwrap();
        assert_eq!(older.data, [2]);
        assert!(!older.contiguous);
    }

    fn timed_video_meta(seq: u64, ticks: u64, marker: bool, received: Instant) -> RtpMeta {
        let mut meta = video_meta(seq, ticks, marker);
        meta.received = received;
        meta
    }

    #[test]
    fn incomplete_frame_expires_at_exact_deadline_without_new_input() {
        let base = Instant::now();
        let timeout = Duration::from_millis(100);
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(
            timed_video_meta(100, 90_000, false, base),
            vec![0x7c, 0x85, 1],
        );
        assert_eq!(buffer.poll_timeout(timeout), Some(base + timeout));
        assert!(buffer
            .pop_with_timeout(base + Duration::from_millis(99), timeout)
            .is_none());
        assert_eq!(sequences(&buffer), [100]);
        assert!(buffer.pop_with_timeout(base + timeout, timeout).is_none());
        assert!(buffer.queue.is_empty());
        assert_eq!(buffer.poll_timeout(timeout), None);
        buffer.push(
            timed_video_meta(100, 90_000, true, base + timeout),
            vec![0x65, 2],
        );
        assert!(buffer.queue.is_empty());
    }

    #[test]
    fn late_fragment_before_timeout_completes_frame_without_discontinuity() {
        let base = Instant::now();
        let timeout = Duration::from_millis(100);
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(
            timed_video_meta(100, 90_000, false, base),
            vec![0x7c, 0x85, 1],
        );
        buffer.push(
            timed_video_meta(102, 90_000, true, base),
            vec![0x7c, 0x45, 3],
        );
        assert!(buffer.pop_with_timeout(base, timeout).is_none());
        buffer.push(
            timed_video_meta(101, 90_000, false, base + Duration::from_millis(99)),
            vec![0x7c, 0x05, 2],
        );
        assert_eq!(buffer.poll_timeout(timeout), None);
        let output = buffer
            .pop_with_timeout(base + Duration::from_millis(99), timeout)
            .unwrap()
            .unwrap();
        assert_eq!(output.data, [0, 0, 0, 1, 0x65, 1, 2, 3]);
        assert!(output.contiguous);
    }

    #[test]
    fn markerless_frame_expires_instead_of_using_timestamp_fallback_in_timed_mode() {
        let base = Instant::now();
        let timeout = Duration::from_millis(100);
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(timed_video_meta(100, 90_000, false, base), vec![0x61, 1]);
        buffer.push(timed_video_meta(101, 93_000, true, base), vec![0x65, 2]);
        assert!(buffer.pop_with_timeout(base, timeout).is_none());
        assert_eq!(buffer.poll_timeout(timeout), Some(base + timeout));
        let output = buffer
            .pop_with_timeout(base + timeout, timeout)
            .unwrap()
            .unwrap();
        assert_eq!(output.meta[0].seq_no, SeqNo(101));
        assert!(!output.contiguous);
        assert!(buffer.queue.is_empty());
    }

    #[test]
    fn complete_frame_after_gap_can_progress_on_timeout_below_hold_back() {
        let base = Instant::now();
        let timeout = Duration::from_millis(100);
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 3);
        let mut first = meta(100);
        first.received = base;
        buffer.push(first, vec![1]);
        buffer.pop_with_timeout(base, timeout).unwrap().unwrap();
        let mut next = meta(102);
        next.received = base;
        buffer.push(next, vec![3]);
        assert!(buffer.pop_with_timeout(base, timeout).is_none());
        assert_eq!(buffer.poll_timeout(timeout), Some(base + timeout));
        assert!(
            !buffer
                .pop_with_timeout(base + timeout, timeout)
                .unwrap()
                .unwrap()
                .contiguous
        );
    }

    #[test]
    fn expired_frame_does_not_expire_younger_frame_or_restart_its_clock() {
        let base = Instant::now();
        let timeout = Duration::from_millis(100);
        let later = base + Duration::from_millis(50);
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(
            timed_video_meta(100, 90_000, false, base),
            vec![0x7c, 0x81, 1],
        );
        buffer.push(timed_video_meta(103, 93_000, true, later), vec![0x65, 2]);
        assert!(buffer.pop_with_timeout(base + timeout, timeout).is_none());
        assert_eq!(sequences(&buffer), [103]);
        assert_eq!(buffer.poll_timeout(timeout), Some(later + timeout));
        let output = buffer
            .pop_with_timeout(later + timeout, timeout)
            .unwrap()
            .unwrap();
        assert_eq!(output.meta[0].seq_no, SeqNo(103));
        assert!(!output.contiguous);
    }

    #[test]
    fn incomplete_frames_wait_for_time_even_when_hold_back_is_reached() {
        let base = Instant::now();
        let timeout = Duration::from_millis(100);
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 1);
        buffer.push(
            timed_video_meta(100, 90_000, false, base),
            vec![0x7c, 0x81, 1],
        );
        buffer.push(timed_video_meta(103, 93_000, true, base), vec![0x65, 2]);
        assert!(buffer.pop_with_timeout(base, timeout).is_none());
        assert_eq!(sequences(&buffer), [100, 103]);
        assert!(buffer.pop_with_timeout(base + timeout, timeout).is_some());
    }

    #[test]
    fn recovery_pending_keeps_incomplete_frame_even_after_long_wait() {
        let base = Instant::now();
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 1);
        buffer.push(
            timed_video_meta(100, 90_000, false, base),
            vec![0x7c, 0x85, 1],
        );
        buffer.push(timed_video_meta(103, 93_000, true, base), vec![0x65, 2]);
        let (range, received) = buffer.recovery_candidate().unwrap();
        assert_eq!(range, SeqNo(100)..SeqNo(103));
        assert_eq!(received, base);
        assert!(buffer
            .pop_with_recovery(base + Duration::from_secs(60), None)
            .is_none());
        assert_eq!(sequences(&buffer), [100, 103]);
    }

    #[test]
    fn recovery_deadline_can_be_extended_and_expires_at_exact_time() {
        let base = Instant::now();
        let first_deadline = base + Duration::from_millis(100);
        let extended = base + Duration::from_millis(300);
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(
            timed_video_meta(100, 90_000, false, base),
            vec![0x7c, 0x85, 1],
        );
        assert!(buffer
            .pop_with_recovery(base, Some(first_deadline))
            .is_none());
        assert!(buffer
            .pop_with_recovery(first_deadline, Some(extended))
            .is_none());
        assert_eq!(sequences(&buffer), [100]);
        assert!(buffer.pop_with_recovery(extended, Some(extended)).is_none());
        assert!(buffer.queue.is_empty());
        assert!(buffer.last_expired);
    }

    #[test]
    fn recovery_gap_uses_external_deadline_without_local_timeout() {
        let base = Instant::now();
        let deadline = base + Duration::from_millis(80);
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 3);
        buffer.push(meta(100), vec![1]);
        buffer.pop().unwrap().unwrap();
        buffer.push(meta(102), vec![3]);
        assert_eq!(
            buffer.recovery_candidate().unwrap().0,
            SeqNo(101)..SeqNo(102)
        );
        assert!(buffer
            .pop_with_recovery(deadline - Duration::from_millis(1), Some(deadline))
            .is_none());
        let output = buffer
            .pop_with_recovery(deadline, Some(deadline))
            .unwrap()
            .unwrap();
        assert_eq!(output.data, [3]);
        assert!(!output.contiguous);
        assert!(buffer.recovery_candidate().is_none());
    }

    #[test]
    fn contiguous_recovered_frame_does_not_wait_for_deadline() {
        let base = Instant::now();
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(
            timed_video_meta(100, 90_000, false, base),
            vec![0x7c, 0x85, 1],
        );
        buffer.push(
            timed_video_meta(102, 90_000, true, base),
            vec![0x7c, 0x45, 3],
        );
        assert!(buffer.pop_with_recovery(base, None).is_none());
        buffer.push(
            timed_video_meta(101, 90_000, false, base),
            vec![0x7c, 0x05, 2],
        );
        assert!(buffer.recovery_candidate().is_none());
        let output = buffer.pop_with_recovery(base, None).unwrap().unwrap();
        assert_eq!(output.data, [0, 0, 0, 1, 0x65, 1, 2, 3]);
        assert!(output.contiguous);
    }

    #[test]
    fn recovery_expiration_does_not_reuse_deadline_for_later_frames() {
        let base = Instant::now();
        let deadline = base + Duration::from_millis(100);
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(timed_video_meta(100, 90_000, false, base), vec![0x61, 1]);
        buffer.push(timed_video_meta(101, 93_000, true, base), vec![0x65, 2]);
        assert_eq!(
            buffer.recovery_candidate().unwrap().0,
            SeqNo(100)..SeqNo(101)
        );
        assert!(buffer.pop_with_recovery(deadline, Some(deadline)).is_none());
        assert_eq!(sequences(&buffer), [101]);
        // Expiration needs recovery accounting even with an empty sequence gap.
        assert_eq!(
            buffer.recovery_candidate().unwrap().0,
            SeqNo(101)..SeqNo(101)
        );
        assert!(buffer.pop_with_recovery(deadline, None).is_none());
        let next_deadline = deadline + Duration::from_millis(50);
        let output = buffer
            .pop_with_recovery(next_deadline, Some(next_deadline))
            .unwrap()
            .unwrap();
        assert_eq!(output.meta[0].seq_no, SeqNo(101));
        assert!(!output.contiguous);
    }

    #[test]
    fn recovery_keeps_upstream_count_threshold_for_complete_gap_candidate() {
        let base = Instant::now();
        let mut buffer = DepacketizingBuffer::new(OpusDepacketizer, 2);
        buffer.push(meta(100), vec![1]);
        buffer.pop().unwrap().unwrap();
        buffer.push(meta(102), vec![3]);
        assert!(buffer.pop_with_recovery(base, None).is_none());
        buffer.push(meta(103), vec![4]);
        let output = buffer.pop_with_recovery(base, None).unwrap().unwrap();
        assert_eq!(output.data, [3]);
        assert!(!output.contiguous);
    }

    #[test]
    fn padding_between_and_inside_frames_preserves_sequence_continuity() {
        let base = Instant::now();
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        buffer.push(video_meta(100, 90_000, true), vec![0x61, 1]);
        buffer.pop().unwrap().unwrap();
        buffer.push_padding(video_meta(101, 123, true));
        buffer.push(video_meta(102, 93_000, false), vec![0x7c, 0x81, 2]);
        buffer.push_padding(video_meta(103, 456, true));
        buffer.push(video_meta(104, 93_000, true), vec![0x7c, 0x41, 3]);
        let output = buffer
            .pop_with_timeout(base + Duration::from_secs(1), Duration::from_millis(50))
            .unwrap()
            .unwrap();
        assert_eq!(output.data, [0, 0, 0, 1, 0x61, 2, 3]);
        assert!(output.contiguous);
        buffer.push_padding(video_meta(105, 0, true));
        assert_eq!(buffer.poll_timeout(Duration::from_millis(50)), None);
        assert!(buffer.pop().is_none());
    }

    #[test]
    fn missing_fu_end_cannot_contaminate_next_keyframe() {
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        // RTP marker ends this frame, but its NAL fragment never ended.
        buffer.push(video_meta(100, 90_000, true), vec![0x7c, 0x85, 99]);
        assert!(matches!(
            buffer.pop(),
            Some(Err(PacketError::IncompleteH264Fragment))
        ));
        buffer.push(video_meta(101, 93_000, false), vec![0x7c, 0x85, 1]);
        buffer.push(video_meta(102, 93_000, true), vec![0x7c, 0x45, 2]);
        assert_eq!(
            buffer.pop().unwrap().unwrap().data,
            [0, 0, 0, 1, 0x65, 1, 2]
        );
    }
}
