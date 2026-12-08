use bms_model::TimeUs;

use super::{join_sections, limits, sample, split_sections, wrap};
use crate::{CancelReason, DecodeError, EndStatus, PlayRecord, body_bytes, decode, encode};

const STATUS: usize = crate::Section::Status as usize;
const TUNING: usize = crate::Section::Tuning as usize;

fn cancelled(reason: CancelReason) -> PlayRecord {
    let mut rec = sample(9);
    rec.status.end = EndStatus::CancelledBeforePlayback(reason);
    rec.start_tuning = None;
    rec.status.finalized = TimeUs(0);
    rec
}

#[test]
fn a_capture_cancelled_before_playback_keeps_its_opening_and_reason() {
    let reasons = [
        CancelReason::Quit,
        CancelReason::Retry,
        CancelReason::Close,
        CancelReason::FocusLost,
        CancelReason::Failed,
        CancelReason::Exhausted,
    ];
    for (tag, reason) in (0_u8..).zip(reasons) {
        let rec = cancelled(reason);
        assert!(!rec.played());
        assert!(!rec.events.is_empty());
        let sections = split_sections(&body_bytes(&rec));
        assert!(sections[TUNING].is_empty());
        assert_eq!(sections[STATUS], [2, tag, 4]);
        assert_eq!(decode(&encode(&rec), &limits()), Ok(rec));
    }
}

#[test]
fn an_unknown_cancel_reason_is_refused() {
    let mut sections = split_sections(&body_bytes(&cancelled(CancelReason::Quit)));
    sections[STATUS][1] = 6;
    assert_eq!(
        decode(&wrap(&join_sections(&sections), 3), &limits()),
        Err(DecodeError::InvalidValue("cancel reason"))
    );
}

#[test]
fn a_record_with_a_ready_history_is_refused() {
    let mut old = encode(&sample(9));
    old[4..6].copy_from_slice(&9_u16.to_le_bytes());
    assert_eq!(
        decode(&old, &limits()),
        Err(DecodeError::UnsupportedVersion(9))
    );
}
