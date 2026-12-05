// Counter extension adapted from str0m 0.26.0, src/rtp/header.rs.
// See UPSTREAM.md and LICENSE files. Stream state and input checks are local adaptations.

use std::num::NonZeroU32;

use crate::{MediaTime, SeqNo};

/// Extends wire counters for one RTP stream with a fixed negotiated clock rate.
///
/// Keep one instance per SSRC and create a fresh instance on stream restart or
/// clock-rate changes. This is not an SRTP rollover counter and does not decrypt
/// or authenticate packets. Apply it to normalized media packets after RTX repair.
///
/// As with upstream's nearest-cycle inference, unambiguous extension requires
/// counter displacement of less than half the wire counter's range. It cannot
/// infer arbitrarily long pauses, multiple unseen wraps or sender restarts.
#[derive(Debug, Clone)]
pub struct RtpCounterExtender {
    clock_rate: NonZeroU32,
    max_seq: Option<u64>,
    max_time: Option<u64>,
}

impl RtpCounterExtender {
    /// Creates independent counter state for a single RTP stream.
    pub fn new(clock_rate: NonZeroU32) -> Self {
        Self {
            clock_rate,
            max_seq: None,
            max_time: None,
        }
    }

    /// Extends the header's sequence number and timestamp without changing it.
    ///
    /// Late packets retain their older extended values without moving the
    /// reference state backwards. Returns `None` without changing state when
    /// the inferred cycle would be negative or exceed `u64` representation.
    /// For example, after starting at sequence 0, a late sequence 65535 would
    /// belong before the representable initial epoch and is rejected.
    pub fn extend(&mut self, header: &rtp::header::Header) -> Option<(SeqNo, MediaTime)> {
        let seq = extend_u16(self.max_seq, header.sequence_number);
        let ticks = extend_u32(self.max_time, header.timestamp);
        let invalid_seq = self
            .max_seq
            .is_some_and(|previous| previous.abs_diff(seq) > (1 << 15));
        let invalid_time = self
            .max_time
            .is_some_and(|previous| previous.abs_diff(ticks) > (1 << 31));
        if invalid_seq || invalid_time {
            return None;
        }
        self.max_seq = Some(self.max_seq.map_or(seq, |previous| previous.max(seq)));
        self.max_time = Some(self.max_time.map_or(ticks, |previous| previous.max(ticks)));
        Some((
            SeqNo(seq),
            MediaTime {
                ticks,
                clock_rate: self.clock_rate,
            },
        ))
    }

    /// Extends only the sequence number of a pure padding packet.
    ///
    /// Padding has no media sample: its wire timestamp must not initialize or
    /// advance the media clock. The returned time is the last media reference
    /// (or zero before any media); it is bookkeeping for `push_padding()` only.
    pub fn extend_padding(&mut self, sequence_number: u16) -> Option<(SeqNo, MediaTime)> {
        let seq = extend_u16(self.max_seq, sequence_number);
        if self
            .max_seq
            .is_some_and(|previous| previous.abs_diff(seq) > (1 << 15))
        {
            return None;
        }
        self.max_seq = Some(self.max_seq.map_or(seq, |previous| previous.max(seq)));
        Some((
            SeqNo(seq),
            MediaTime {
                ticks: self.max_time.unwrap_or(0),
                clock_rate: self.clock_rate,
            },
        ))
    }
}

macro_rules! mk_extend {
    ($id:ident, $t:ty, $bits:expr) => {
        /// "extend" a less than 64 bit sequence number into a 64 bit by
        /// using the knowledge of the previous such sequence number.
        pub fn $id(prev_ext_seq: Option<u64>, seq: $t) -> u64 {
            const MAX: u64 = 2_u64.pow($bits); // u16: 65_536;
            const HALF: u64 = MAX / 2; // u16: 32_768
            const BITS: usize = $bits;
            const VAL_MASK: u64 = ((1 << BITS) - 1);
            const ROC_MASK: i64 = (u64::MAX >> BITS) as i64;

            // We define the index of the SRTP packet corresponding to a given
            // ROC and RTP sequence number to be the 48-bit quantity
            //       i = 2^16 * ROC + SEQ.
            //
            // https://tools.ietf.org/html/rfc3711#appendix-A
            //

            // Mask seq to the N bits we are considering.
            // As an example, this allows us to handle the wrap-around of 7 bit
            // values while storing them in u8
            let seq = seq as u64 & VAL_MASK;

            if prev_ext_seq.is_none() {
                // No wrap-around so far.
                return seq;
            }

            let prev_index = prev_ext_seq.unwrap();
            let roc = (prev_index >> BITS) as i64; // how many wrap-arounds.
            let prev_seq = prev_index & (MAX - 1); // u16: 0xffff

            let v = if prev_seq < HALF {
                if seq > HALF + prev_seq {
                    (roc - 1) & ROC_MASK
                } else {
                    roc
                }
            } else if prev_seq > seq + HALF {
                (roc + 1) & ROC_MASK
            } else {
                roc
            };

            if v < 0 {
                return 0;
            }

            (v as u64) * MAX + seq
        }
    };
}

mk_extend!(extend_u16, u16, 16);
mk_extend!(extend_u32, u32, 32);

#[cfg(test)]
mod tests {
    use super::*;

    // Preserved upstream extension cases, including the raw helper's unsigned
    // representation of a previous epoch. The public wrapper rejects that case.
    #[test]
    fn extend_u16_wrap_around() {
        assert_eq!(extend_u16(None, 0), 0);
        assert_eq!(extend_u16(Some(0), 1), 1);
        assert_eq!(extend_u16(Some(65_535), 0), 65_536);
        assert_eq!(extend_u16(Some(65_500), 2), 65_538);
        assert_eq!(extend_u16(Some(2), 1), 1);
        assert_eq!(extend_u16(Some(65_538), 1), 65_537);
        assert_eq!(extend_u16(Some(3), 3), 3);
        assert_eq!(extend_u16(Some(65_500), 65_500), 65_500);
    }

    #[test]
    fn extend_u16_with_0_prev() {
        let seq = u16::MAX / 2 + 2;
        let expected = u64::MAX - (u16::MAX - seq) as u64;
        assert_eq!(extend_u16(Some(0), seq), expected);
    }

    #[test]
    fn extend_u32_wrap_around() {
        const U32MAX: u64 = u32::MAX as u64 + 1;
        assert_eq!(extend_u32(None, 0), 0);
        assert_eq!(extend_u32(Some(0), 1), 1);
        assert_eq!(extend_u32(Some(U32MAX - 1), 0), U32MAX);
        assert_eq!(extend_u32(Some(U32MAX - 32), 2), U32MAX + 2);
        assert_eq!(extend_u32(Some(2), 1), 1);
        assert_eq!(extend_u32(Some(U32MAX + 2), 1), U32MAX + 1);
        assert_eq!(extend_u32(Some(3), 3), 3);
        assert_eq!(
            extend_u32(Some(U32MAX - 32), (U32MAX - 32) as u32),
            U32MAX - 32
        );
    }

    #[test]
    fn extend_u32_with_0_prev() {
        let seq = u32::MAX / 2 + 2;
        let expected = u64::MAX - (u32::MAX - seq) as u64;
        assert_eq!(extend_u32(Some(0), seq), expected);
    }

    fn header(seq: u16, timestamp: u32) -> rtp::header::Header {
        rtp::header::Header {
            sequence_number: seq,
            timestamp,
            ..Default::default()
        }
    }

    fn extender() -> RtpCounterExtender {
        RtpCounterExtender::new(NonZeroU32::new(90_000).unwrap())
    }

    #[test]
    fn late_pre_wrap_packet_does_not_move_reference_backwards() {
        let mut extender = extender();
        let cycle = 1_u64 << 32;
        let packets = [
            (65_534, u32::MAX - 1, 65_534, cycle - 2),
            (0, 0, 65_536, cycle),
            (65_535, u32::MAX, 65_535, cycle - 1),
            (1, 1, 65_537, cycle + 1),
        ];
        for (seq, timestamp, expected_seq, expected_time) in packets {
            let (extended, time) = extender.extend(&header(seq, timestamp)).unwrap();
            assert_eq!(extended, SeqNo(expected_seq));
            assert_eq!(time.ticks, expected_time);
            assert_eq!(time.clock_rate.get(), 90_000);
        }
        assert_eq!(extender.max_seq, Some(65_537));
        assert_eq!(extender.max_time, Some(cycle + 1));
    }

    #[test]
    fn duplicates_and_same_frame_timestamp_keep_reference_stable() {
        let mut extender = extender();
        let first = extender.extend(&header(100, 90_000)).unwrap();
        assert_eq!(extender.extend(&header(100, 90_000)), Some(first));
        assert_eq!(extender.extend(&header(102, 90_000)).unwrap().0, SeqNo(102));
        assert_eq!(extender.extend(&header(101, 90_000)).unwrap().0, SeqNo(101));
        assert_eq!(extender.max_seq, Some(102));
        assert_eq!(extender.max_time, Some(90_000));
    }

    #[test]
    fn sequence_and_timestamp_wrap_independently() {
        let mut extender = extender();
        extender.extend(&header(65_535, 100)).unwrap();
        let (seq, time) = extender.extend(&header(0, 101)).unwrap();
        assert_eq!(seq, SeqNo(65_536));
        assert_eq!(time.ticks, 101);

        let mut other = self::extender();
        other.extend(&header(10, u32::MAX)).unwrap();
        let (seq, time) = other.extend(&header(11, 0)).unwrap();
        assert_eq!(seq, SeqNo(11));
        assert_eq!(time.ticks, 1_u64 << 32);
    }

    #[test]
    fn unrepresentable_previous_epoch_is_rejected_without_state_change() {
        let mut extender = extender();
        extender.extend(&header(0, 0)).unwrap();
        assert!(extender.extend(&header(65_535, 1)).is_none());
        assert!(extender.extend(&header(1, u32::MAX)).is_none());
        assert_eq!(extender.max_seq, Some(0));
        assert_eq!(extender.max_time, Some(0));
        assert_eq!(extender.extend(&header(1, 1)).unwrap().0, SeqNo(1));
    }

    #[test]
    fn extension_tracks_multiple_sequence_cycles() {
        let mut extender = extender();
        for extended in (0..=196_608_u64).step_by(16_384) {
            let (seq, time) = extender
                .extend(&header(extended as u16, extended as u32))
                .unwrap();
            assert_eq!(seq, SeqNo(extended));
            assert_eq!(time.ticks, extended);
        }
    }

    #[test]
    fn extended_packets_assemble_in_order_across_wraparound() {
        use crate::{DepacketizingBuffer, H264Depacketizer, RtpMeta};
        use std::time::Instant;

        let mut extender = extender();
        let mut buffer = DepacketizingBuffer::new(H264Depacketizer::default(), 3);
        let packets = [
            (65_534, u32::MAX, false, vec![0x7c, 0x85, 1]),
            (0, u32::MAX, true, vec![0x7c, 0x45, 3]),
            (65_535, u32::MAX, false, vec![0x7c, 0x05, 2]),
            (1, 0, true, vec![0x61, 4]),
        ];
        for (seq, timestamp, marker, payload) in packets {
            let mut header = header(seq, timestamp);
            header.marker = marker;
            let (seq_no, time) = extender.extend(&header).unwrap();
            buffer.push(
                RtpMeta {
                    received: Instant::now(),
                    time,
                    seq_no,
                    header,
                    last_sender_info: None,
                },
                payload,
            );
        }
        let first = buffer.pop().unwrap().unwrap();
        assert_eq!(first.data, [0, 0, 0, 1, 0x65, 1, 2, 3]);
        assert_eq!(
            first
                .meta
                .iter()
                .map(|meta| meta.seq_no.0)
                .collect::<Vec<_>>(),
            [65_534, 65_535, 65_536]
        );
        assert_eq!(first.time.ticks, u32::MAX as u64);
        let next = buffer.pop().unwrap().unwrap();
        assert_eq!(next.time.ticks, 1_u64 << 32);
        assert!(next.contiguous);
    }

    #[test]
    fn padding_does_not_initialize_or_advance_media_timestamp() {
        let mut extender = extender();
        assert_eq!(extender.extend_padding(100).unwrap().0, SeqNo(100));
        assert!(extender.max_time.is_none());
        let (_, time) = extender.extend(&header(101, u32::MAX)).unwrap();
        assert_eq!(time.ticks, u32::MAX as u64);
        assert_eq!(extender.extend_padding(102).unwrap().1, time);
        assert_eq!(
            extender.extend(&header(103, 0)).unwrap().1.ticks,
            1_u64 << 32
        );
    }
}
