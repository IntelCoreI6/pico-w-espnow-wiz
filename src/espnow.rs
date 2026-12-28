//! Minimal ESP-NOW frame encoder/decoder over IEEE 802.11 Vendor-Specific Action Frames.

use portable_atomic::{AtomicU32, Ordering};

pub const ESP_NOW_CATEGORY: u8 = 0x7F; // 127: Vendor-Specific
pub const ESP_NOW_ELEMENT_ID: u8 = 0xDD; // 221: Vendor-Specific IE
pub const ESP_NOW_TYPE: u8 = 0x04;
pub const ESP_NOW_VERSION: u8 = 0x01;
pub const ESPRESSIF_OUI: [u8; 3] = [0x18, 0xFE, 0x34];
pub const BROADCAST_MAC: [u8; 6] = [0xFF; 6];
pub const MAX_PAYLOAD_LEN: usize = 250;
pub const HEADER_LEN: usize = 15;

static RANDOM_STATE: AtomicU32 = AtomicU32::new(0xA341_316C);

fn next_random_value() -> u32 {
    let mut state = RANDOM_STATE.load(Ordering::Relaxed);
    loop {
        let mut next = state;
        next ^= next << 13;
        next ^= next >> 17;
        next ^= next << 5;
        match RANDOM_STATE.compare_exchange_weak(state, next, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(_) => return next,
            Err(actual) => state = actual,
        }
    }
}

/// Encode an ESP-NOW payload into a raw 802.11 Action Frame body (starting at Category).
/// Returns the total frame length, or `None` if `payload` exceeds `MAX_PAYLOAD_LEN`.
pub fn encode_frame(out: &mut [u8; 265], payload: &[u8]) -> Option<usize> {
    if payload.len() > MAX_PAYLOAD_LEN {
        return None;
    }

    out[0] = ESP_NOW_CATEGORY;
    out[1..4].copy_from_slice(&ESPRESSIF_OUI);
    out[4..8].copy_from_slice(&next_random_value().to_le_bytes());
    out[8] = ESP_NOW_ELEMENT_ID;
    // Element length = OUI(3) + Type(1) + Version(1) + Payload(N)
    out[9] = (5 + payload.len()) as u8;
    out[10..13].copy_from_slice(&ESPRESSIF_OUI);
    out[13] = ESP_NOW_TYPE;
    out[14] = ESP_NOW_VERSION;
    out[HEADER_LEN..HEADER_LEN + payload.len()].copy_from_slice(payload);

    Some(HEADER_LEN + payload.len())
}

/// Parse an incoming 802.11 Action Frame body as an ESP-NOW frame.
/// Returns `(version, payload)` if valid.
pub fn decode_frame(body: &[u8]) -> Option<(u8, &[u8])> {
    if body.len() < HEADER_LEN {
        return None;
    }
    if body[0] != ESP_NOW_CATEGORY || body[1..4] != ESPRESSIF_OUI {
        return None;
    }
    if body[8] != ESP_NOW_ELEMENT_ID || body[10..13] != ESPRESSIF_OUI || body[13] != ESP_NOW_TYPE {
        return None;
    }

    let elem_len = body[9] as usize;
    if elem_len < 5 {
        return None;
    }
    let end = 10 + elem_len;
    if end > body.len() {
        return None;
    }

    Some((body[14], &body[HEADER_LEN..end]))
}

#[cfg(test)]
mod tests {
    use super::{HEADER_LEN, encode_frame};

    #[test]
    fn each_frame_gets_a_different_random_value() {
        let mut first = [0u8; 265];
        let mut second = [0u8; 265];

        assert_eq!(encode_frame(&mut first, &[]), Some(HEADER_LEN));
        assert_eq!(encode_frame(&mut second, &[]), Some(HEADER_LEN));

        assert_ne!(&first[4..8], &second[4..8]);
    }
}
