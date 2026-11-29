//! Minimal ESP-NOW frame encoder/decoder over IEEE 802.11 Vendor-Specific Action Frames.

pub const ESP_NOW_CATEGORY: u8 = 0x7F; // 127: Vendor-Specific
pub const ESP_NOW_ELEMENT_ID: u8 = 0xDD; // 221: Vendor-Specific IE
pub const ESP_NOW_TYPE: u8 = 0x04;
pub const ESP_NOW_VERSION: u8 = 0x01;
pub const ESPRESSIF_OUI: [u8; 3] = [0x18, 0xFE, 0x34];
pub const BROADCAST_MAC: [u8; 6] = [0xFF; 6];
pub const MAX_PAYLOAD_LEN: usize = 250;
pub const HEADER_LEN: usize = 15;

/// Encode an ESP-NOW payload into a raw 802.11 Action Frame body (starting at Category).
/// Returns the total frame length, or `None` if `payload` exceeds `MAX_PAYLOAD_LEN`.
pub fn encode_frame(out: &mut [u8; 265], payload: &[u8]) -> Option<usize> {
    if payload.len() > MAX_PAYLOAD_LEN {
        return None;
    }

    out[0] = ESP_NOW_CATEGORY;
    out[1..4].copy_from_slice(&ESPRESSIF_OUI);
    // Random 4-byte value per ESP-NOW spec
    out[4..8].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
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
