// Adapted from str0m 0.26.0, src/packet/buffer_rx.rs. See UPSTREAM.md and LICENSE files.

use std::{collections::VecDeque, ops::RangeInclusive, sync::Arc, time::Instant};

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

/// Receives and orders RTP payloads for one stream using one codec depacketizer.
///
/// Implements insertion, candidate detection and frame-count-based output.
/// Timeouts and recovery deadlines are not implemented yet. Supply already extended
/// sequence numbers and timestamps from a single stream and clock domain.
#[derive(Debug)]
pub struct DepacketizingBuffer<D: Depacketizer> {
    depack: D,
    hold_back: usize,
    queue: VecDeque<Entry>,
    candidates: Vec<FrameCandidate>,
    candidates_dirty: bool,
    last_processed: Option<SeqNo>,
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
        }
    }

    /// Inserts a payload in extended sequence-number order, ignoring duplicates.
    ///
    /// At capacity, retain the newest 4,096 packets by sequence number. This
    /// method does not assemble frames or request missing packets.
    pub fn push(&mut self, meta: RtpMeta, data: impl Into<Arc<[u8]>>) {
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

        let data = data.into();
        let head = self.depack.is_partition_head(&data);
        let tail = self.depack.is_partition_tail(meta.header.marker, &data);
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
    /// without a tail are eligible in this count-only mode; timeout/recovery
    /// modes will apply their own policy in a later step.
    pub fn pop(&mut self) -> Option<Result<Depacketized, PacketError>> {
        let candidate = self.frame_candidates().first()?.clone();
        let first_seq = *candidate.sequence_range.start();
        let last_seq = *candidate.sequence_range.end();
        let contiguous = self
            .last_processed
            .is_none_or(|last| last.0.checked_add(1) == Some(first_seq.0));
        if !contiguous && self.candidates.len() < self.hold_back {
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
        let result = (|| {
            for entry in self.queue.range(start..=stop) {
                self.depack
                    .depacketize(&entry.data, &mut data, &mut codec_extra)?;
                meta.push(entry.meta.clone());
            }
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
}
