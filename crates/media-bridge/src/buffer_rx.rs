// Adapted from str0m 0.26.0, src/packet/buffer_rx.rs. See UPSTREAM.md and LICENSE files.

use std::{collections::VecDeque, sync::Arc};

use crate::{Depacketizer, RtpMeta, SeqNo};

// Match the upstream bound, including incomplete frames.
const MAX_BUFFERED_PACKETS: usize = 4096;

#[derive(Debug)]
struct Entry {
    meta: RtpMeta,
    // Retained for frame assembly in the next implementation step.
    #[allow(dead_code)]
    data: Arc<[u8]>,
    #[allow(dead_code)]
    head: bool,
    #[allow(dead_code)]
    tail: bool,
}

/// Receives and orders RTP payloads for one stream using one codec depacketizer.
///
/// Currently implements packet insertion only. Frame detection, output and
/// waiting/recovery behavior will be added separately. Supply already extended
/// sequence numbers and timestamps from a single stream and clock domain.
#[derive(Debug)]
pub struct DepacketizingBuffer<D: Depacketizer> {
    depack: D,
    hold_back: usize,
    queue: VecDeque<Entry>,
    // Frame extraction will advance this cutoff when output is implemented.
    last_processed: Option<SeqNo>,
}

impl<D: Depacketizer> DepacketizingBuffer<D> {
    /// Creates an insertion-only buffer.
    ///
    /// As upstream, `hold_back == 0` allows packets at or before the processed
    /// cutoff. Frame-count waiting is not implemented in this step.
    pub fn new(depack: D, hold_back: usize) -> Self {
        Self {
            depack,
            hold_back,
            queue: VecDeque::new(),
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
}
