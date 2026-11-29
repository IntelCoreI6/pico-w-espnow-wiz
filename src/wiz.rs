//! WiZmote 13-byte ESP-NOW payload encoder for direct local WiZ light control.

/// WiZmote button codes.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WizButton {
    On = 1,
    Off = 2,
    Night = 3,
    DimDown = 8,
    DimUp = 9,
    Preset1 = 16,
    Preset2 = 17,
    Preset3 = 18,
    Preset4 = 19,
}

/// Encode a 13-byte WiZmote ESP-NOW payload.
///
/// Layout:
/// - `[0]`     `program`: `0x91` for ON (includes pairing bit), `0x81` for all other buttons
/// - `[1..5]`  `sequence`: 32-bit little-endian incrementing counter
/// - `[5]`     `dType1`: `0x20` (button)
/// - `[6]`     `button`: button code
/// - `[7]`     `dType2`: `0x01` (battery level)
/// - `[8]`     `battery`: `100` (`0x64`)
/// - `[9..13]` `mac`: 4-byte trailer (`0x00 * 4`)
pub fn encode_wizmote_payload(button: WizButton, seq: u32) -> [u8; 13] {
    let program = match button {
        WizButton::On => 0x91,
        _ => 0x81,
    };
    let seq_bytes = seq.to_le_bytes();
    [
        program,
        seq_bytes[0],
        seq_bytes[1],
        seq_bytes[2],
        seq_bytes[3],
        0x20,
        button as u8,
        0x01,
        100,
        0x00,
        0x00,
        0x00,
        0x00,
    ]
}
