# Pico W ESP-NOW WiZ Controller

A bare-metal Rust (`embassy-rp`) **ESP-NOW** stack for the **Raspberry Pi Pico W 1** (`RP2040` + Infineon `CYW43439`) that directly controls nearby **Philips WiZ** lights over 2.4 GHz ESP-NOW — **no router or internet required**.

## How It Works

1. **CYW43439 Raw 802.11 Action Frames ([`vendor/cyw43-0.7.0`](vendor/cyw43-0.7.0)):**
   Patches `cyw43 0.7.0` (inspired by [`hazard3-cyw43`](https://github.com/jorgeandrecastro/Hazard3)) to expose raw IEEE 802.11 Action Frame TX/RX on the stock `43439A0` firmware:
   - `Control::set_channel` (`WLC_UP`, `mpc=0`, `SetPm=0`, `SetChannel`)
   - `Control::send_action_frame` via `bsscfg:actframe` (`WlAfParams` / `WlActionFrame`)
   - `Control::listen_action_frames` via `Event::ACTION_FRAME_RX`
   - `Control::set_mac_address` via `cur_etheraddr`

2. **ESP-NOW Framing ([`src/espnow.rs`](src/espnow.rs)):**
   Encodes and decodes Espressif ESP-NOW Vendor-Specific Action Frames (`category = 0x7F`, OUI `18:FE:34`, element ID `0xDD`, type `0x04`, version `0x01`).

3. **WiZmote Protocol ([`src/wiz.rs`](src/wiz.rs)):**
   Encodes the 13-byte WiZmote payload (`0x91` for `ON`, `0x81` for all other buttons, 32-bit LE sequence counter, button codes `1, 2, 3, 8, 9, 16..19`) and sweeps Wi-Fi channels (`1, 6, 11` by default, or single/all `1..13`).

4. **Persistent Sequence Counter ([`src/seq_store.rs`](src/seq_store.rs)):**
   Stores a wear-leveled `seq` checkpoint in the final 4 KB sector of the RP2040's 2 MB flash so WiZ replay protection never rejects button presses after a power cycle or reflash.

## Hardware Buttons (`Pull::Up`, wire GPIO ↔ `GND`)

No external resistors are required — all inputs use the RP2040's internal pull-up resistors and a 40 ms software debounce:

| Function | GPIO | Physical Pin | Notes |
| --- | --- | --- | --- |
| Preset 1 | `GP15` | Pin 20 | |
| Preset 2 | `GP14` | Pin 19 | |
| Preset 3 | `GP9` | Pin 12 | |
| Preset 4 | `GP13` | Pin 17 | |
| Brightness `+` | `GP12` | Pin 16 | Hold auto-repeats every 300 ms |
| Brightness `-` | `GP11` | Pin 15 | Hold auto-repeats every 300 ms |
| On / Off Toggle | `GP10` | Pin 14 | Toggles `ON`/`OFF` state |
| Shared Ground | `GND` | e.g. Pin 18 / 23 | Common rail for all 7 buttons |

Buttons work **standalone** (powered from a wall adapter or power bank) as well as while connected to a PC over USB serial.

## USB Serial CLI (`115200` baud, DTR enabled)

- `on` / `1`, `off` / `0`, `night` / `n`, `up` / `+`, `down` / `-`, `p1`..`p4`
- `pair` — send 10× `ON` pairing bursts
- `ch <1-13>` / `ch sweep` (`1, 6, 11`) / `ch all` (`1..13`)
- `scan` — scan nearby 2.4 GHz Wi-Fi channels
- `seq [num]` — inspect or set the flash-persisted sequence counter
- `mac` / `setmac <XX:XX:XX:XX:XX:XX>` — inspect or spoof the radio MAC
- `listen` — toggle RX ESP-NOW / action frame sniffing
- `bootsel` — reboot into USB UF2 flashing mode

## Building & Flashing

```sh
rustup target add thumbv6m-none-eabi
cargo install elf2uf2-rs
cargo build --release
elf2uf2-rs -d target/thumbv6m-none-eabi/release/pico-w-espnow-wiz
```

## License

- Application code: MIT OR Apache-2.0
- `vendor/cyw43-0.7.0`: Upstream [`embassy-rs/embassy`](https://github.com/embassy-rs/embassy) (`MIT OR Apache-2.0`) with `action-frames` and `set_mac_address` patches
- `firmware/*`: Infineon/Cypress CYW43439 firmware blobs under [`firmware/LICENSE-permissive-binary-license-1.0.txt`](firmware/LICENSE-permissive-binary-license-1.0.txt)
