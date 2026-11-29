#![no_std]
#![no_main]

mod espnow;
mod seq_store;
mod wiz;

use core::fmt::Write as _;

use cyw43::{Control, ScanOptions, aligned_bytes};
use cyw43_pio::{DEFAULT_CLOCK_DIVIDER, PioSpi};
use embassy_executor::Spawner;
use embassy_futures::select::{Either4, select4};
use embassy_rp::bind_interrupts;
use embassy_rp::dma::{Channel as DmaChannel, InterruptHandler as DmaInterruptHandler};
use embassy_rp::gpio::{Input, Level, Output, Pull};
use embassy_rp::peripherals::{DMA_CH0, PIO0, USB};
use embassy_rp::pio::{InterruptHandler as PioInterruptHandler, Pio};
use embassy_rp::usb::{Driver, InterruptHandler as UsbInterruptHandler};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Timer};
use embassy_usb::Builder;
use embassy_usb::class::cdc_acm::{CdcAcmClass, Receiver as CdcReceiver, Sender as CdcSender, State as CdcState};
use panic_halt as _;
use static_cell::StaticCell;

use crate::espnow::{BROADCAST_MAC, decode_frame, encode_frame};
use crate::seq_store::SeqStore;
use crate::wiz::{WizButton, encode_wizmote_payload};

bind_interrupts!(struct Irqs {
    PIO0_IRQ_0 => PioInterruptHandler<PIO0>;
    DMA_IRQ_0 => DmaInterruptHandler<DMA_CH0>;
    USBCTRL_IRQ => UsbInterruptHandler<USB>;
});

#[derive(Clone, Copy)]
enum ButtonAction {
    TogglePower,
    DimUp,
    DimDown,
    Preset1,
    Preset2,
    Preset3,
    Preset4,
}

fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let mut mac = [0u8; 6];
    let mut idx = 0;
    for part in s.trim().split(':') {
        if idx >= 6 || part.len() != 2 {
            return None;
        }
        mac[idx] = u8::from_str_radix(part, 16).ok()?;
        idx += 1;
    }
    if idx == 6 { Some(mac) } else { None }
}

static BUTTON_CH: Channel<CriticalSectionRawMutex, ButtonAction, 8> = Channel::new();

#[embassy_executor::task]
async fn cyw43_task(runner: cyw43::Runner<'static, cyw43::SpiBus<Output<'static>, PioSpi<'static, PIO0, 0>>>) -> ! {
    runner.run().await
}

#[embassy_executor::task]
async fn usb_task(mut usb: embassy_usb::UsbDevice<'static, Driver<'static, USB>>) -> ! {
    usb.run().await
}

/// Scans 7 active-low buttons (wired GPIO -> GND with internal Pull::Up).
/// Debounces at 40 ms (4 x 10 ms ticks) and supports hold-to-repeat on DimUp / DimDown.
#[embassy_executor::task]
async fn button_task(
    toggle: Input<'static>,
    dim_up: Input<'static>,
    dim_down: Input<'static>,
    p1: Input<'static>,
    p2: Input<'static>,
    p3: Input<'static>,
    p4: Input<'static>,
) -> ! {
    let inputs = [toggle, dim_up, dim_down, p1, p2, p3, p4];
    let actions = [
        (ButtonAction::TogglePower, false),
        (ButtonAction::DimUp, true),
        (ButtonAction::DimDown, true),
        (ButtonAction::Preset1, false),
        (ButtonAction::Preset2, false),
        (ButtonAction::Preset3, false),
        (ButtonAction::Preset4, false),
    ];
    let mut held_ticks = [0u16; 7];

    loop {
        Timer::after(Duration::from_millis(10)).await;
        for i in 0..7 {
            if inputs[i].is_low() {
                held_ticks[i] = held_ticks[i].saturating_add(1);
                let (action, repeatable) = actions[i];
                let should_fire = if held_ticks[i] == 4 {
                    true
                } else if repeatable && held_ticks[i] >= 45 && (held_ticks[i] - 45) % 30 == 0 {
                    true
                } else {
                    false
                };
                if should_fire {
                    let _ = BUTTON_CH.try_send(action);
                }
            } else {
                held_ticks[i] = 0;
            }
        }
    }
}

struct LineBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> LineBuf<N> {
    const fn new() -> Self {
        Self { buf: [0; N], len: 0 }
    }
    fn clear(&mut self) {
        self.len = 0;
    }
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> core::fmt::Write for LineBuf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let avail = N.saturating_sub(self.len);
        let n = bytes.len().min(avail);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
        Ok(())
    }
}

async fn usb_write(tx: &mut CdcSender<'static, Driver<'static, USB>>, dtr: bool, s: &str) {
    if !dtr {
        return;
    }
    for chunk in s.as_bytes().chunks(64) {
        if tx.write_packet(chunk).await.is_err() {
            return;
        }
    }
    if !s.is_empty() && s.len() % 64 == 0 {
        let _ = tx.write_packet(&[]).await;
    }
}

async fn read_usb_packet(rx: &mut CdcReceiver<'static, Driver<'static, USB>>, pkt: &mut [u8]) -> usize {
    loop {
        rx.wait_connection().await;
        if let Ok(n) = rx.read_packet(pkt).await {
            return n;
        }
    }
}

#[derive(Clone, Copy)]
enum ChannelMode {
    Single(u8),
    Primary, // 1, 6, 11
    All,     // 1..=13
}

async fn send_wiz_command(
    control: &mut Control<'static>,
    button: WizButton,
    seq_store: &mut SeqStore<'_>,
    channel_mode: ChannelMode,
) {
    let seq = seq_store.next_seq();
    let payload = encode_wizmote_payload(button, seq);
    let mut frame = [0u8; 265];
    let Some(frame_len) = encode_frame(&mut frame, &payload) else {
        return;
    };

    let channels: &[u8] = match &channel_mode {
        ChannelMode::Single(ch) => core::slice::from_ref(ch),
        ChannelMode::Primary => &[1, 6, 11],
        ChannelMode::All => &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13],
    };
    let repeats: usize = match channel_mode {
        ChannelMode::All => 2,
        _ => 3,
    };

    control.gpio_set(0, true).await;
    for &ch in channels {
        control.set_channel(ch).await;
        for _ in 0..repeats {
            let _ = control
                .send_action_frame(BROADCAST_MAC, BROADCAST_MAC, ch, &frame[..frame_len])
                .await;
            // Wait longer than AF_DWELL_TIME_MS (15 ms) so channel switch doesn't abort TX
            Timer::after(Duration::from_millis(25)).await;
        }
    }
    control.gpio_set(0, false).await;
}

const HELP_TEXT: &str = "\r\n=== Pico W ESP-NOW WiZ Controller ===\r\n\
Hardware Buttons (wire each GPIO <-> GND, internal Pull-Up):\r\n\
  GP15 (Pin 20) : Preset 1\r\n\
  GP14 (Pin 19) : Preset 2\r\n\
  GP9  (Pin 12) : Preset 3\r\n\
  GP13 (Pin 17) : Preset 4\r\n\
  GP12 (Pin 16) : Brightness UP (hold repeats)\r\n\
  GP11 (Pin 15) : Brightness DOWN (hold repeats)\r\n\
  GP10 (Pin 14) : On/Off Toggle\r\n\
Serial Commands:\r\n\
  on / 1      : Turn ON\r\n\
  off / 0     : Turn OFF\r\n\
  night / n   : Night light mode\r\n\
  up / +      : Brightness UP\r\n\
  down / -    : Brightness DOWN\r\n\
  p1..p4      : Preset 1..4\r\n\
  pair        : Send 10x ON packets\r\n\
  ch <1-13>   : Lock to single Wi-Fi channel\r\n\
  ch sweep    : Sweep channels 1, 6, 11 (default)\r\n\
  ch all      : Sweep all channels 1..13\r\n\
  scan        : Scan Wi-Fi networks\r\n\
  seq [num]   : Show or set ESP-NOW sequence counter\r\n\
  listen      : Toggle RX ESP-NOW frame sniffing\r\n\
  mac         : Print Pico W MAC address\r\n\
  setmac <..> : Set spoofed MAC\r\n\
  bootsel     : Reboot Pico W into USB UF2 flashing mode\r\n\
  help        : Show this help\r\n> ";

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_rp::init(Default::default());

    // 7 Hardware buttons wired GPIO <-> GND with internal pull-ups
    let btn_toggle = Input::new(p.PIN_10, Pull::Up);
    let btn_up = Input::new(p.PIN_12, Pull::Up);
    let btn_down = Input::new(p.PIN_11, Pull::Up);
    let btn_p1 = Input::new(p.PIN_15, Pull::Up);
    let btn_p2 = Input::new(p.PIN_14, Pull::Up);
    let btn_p3 = Input::new(p.PIN_9, Pull::Up);
    let btn_p4 = Input::new(p.PIN_13, Pull::Up);
    spawner.spawn(button_task(btn_toggle, btn_up, btn_down, btn_p1, btn_p2, btn_p3, btn_p4).unwrap());

    // USB CDC-ACM Serial setup
    let usb_driver = Driver::new(p.USB, Irqs);
    let mut usb_cfg = embassy_usb::Config::new(0x2E8A, 0x000A);
    usb_cfg.manufacturer = Some("Raspberry Pi");
    usb_cfg.product = Some("Pico W ESP-NOW WiZ");
    usb_cfg.serial_number = Some("PICOW-ESPNOW-01");
    usb_cfg.max_power = 100;
    usb_cfg.max_packet_size_0 = 64;

    static CONFIG_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static BOS_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static CONTROL_BUF: StaticCell<[u8; 64]> = StaticCell::new();
    static CDC_STATE: StaticCell<CdcState> = StaticCell::new();

    let mut builder = Builder::new(
        usb_driver,
        usb_cfg,
        CONFIG_DESC.init([0; 256]),
        BOS_DESC.init([0; 256]),
        &mut [],
        CONTROL_BUF.init([0; 64]),
    );

    let cdc = CdcAcmClass::new(&mut builder, CDC_STATE.init(CdcState::new()), 64);
    let usb = builder.build();
    spawner.spawn(usb_task(usb).unwrap());

    let (mut usb_tx, mut usb_rx, usb_ctrl) = cdc.split_with_control();

    // CYW43439 PIO SPI setup (Pico W 1 pinout)
    let fw = aligned_bytes!("../firmware/43439A0.bin");
    let clm = include_bytes!("../firmware/43439A0_clm.bin");
    let nvram = aligned_bytes!("../firmware/nvram_rp2040.bin");

    let pwr = Output::new(p.PIN_23, Level::Low);
    let cs = Output::new(p.PIN_25, Level::High);
    let mut pio = Pio::new(p.PIO0, Irqs);
    let dma = DmaChannel::new(p.DMA_CH0, Irqs);
    let spi = PioSpi::new(
        &mut pio.common,
        pio.sm0,
        DEFAULT_CLOCK_DIVIDER,
        pio.irq0,
        cs,
        p.PIN_24,
        p.PIN_29,
        dma,
    );

    static STATE: StaticCell<cyw43::State> = StaticCell::new();
    let state = STATE.init(cyw43::State::new());
    let (_net_device, mut control, runner) = cyw43::new(state, pwr, spi, fw, nvram).await;
    spawner.spawn(cyw43_task(runner).unwrap());

    control.init(clm).await;
    control.set_channel(1).await;

    // Blink LED 3 times to show ready (works even without USB serial connected)
    for _ in 0..3 {
        control.gpio_set(0, true).await;
        Timer::after(Duration::from_millis(120)).await;
        control.gpio_set(0, false).await;
        Timer::after(Duration::from_millis(120)).await;
    }

    let mut rx_frames = control.listen_action_frames();
    let mut seq_store = SeqStore::new(p.FLASH);
    let mut is_on = false;
    let mut channel_mode = ChannelMode::Primary;
    let mut listen_rx = false;
    let mut prev_dtr = usb_ctrl.dtr();
    if prev_dtr {
        usb_write(&mut usb_tx, true, HELP_TEXT).await;
    }

    let mut cmd_buf = [0u8; 64];
    let mut cmd_len = 0usize;
    let mut pkt = [0u8; 64];
    let mut out = LineBuf::<256>::new();

    loop {
        match select4(
            read_usb_packet(&mut usb_rx, &mut pkt),
            usb_ctrl.control_changed(),
            BUTTON_CH.receive(),
            rx_frames.next(),
        )
        .await
        {
            Either4::First(n) => {
                let dtr = usb_ctrl.dtr();
                for &b in &pkt[..n] {
                    if b == b'\r' || b == b'\n' {
                        if cmd_len > 0 {
                            let cmd = core::str::from_utf8(&cmd_buf[..cmd_len])
                                .unwrap_or("")
                                .trim();
                            usb_write(&mut usb_tx, dtr, "\r\n").await;

                            match cmd {
                                "on" | "1" => {
                                    is_on = true;
                                    send_wiz_command(&mut control, WizButton::On, &mut seq_store, channel_mode).await;
                                    usb_write(&mut usb_tx, dtr, "TX: WiZ ON\r\n").await;
                                }
                                "off" | "0" => {
                                    is_on = false;
                                    send_wiz_command(&mut control, WizButton::Off, &mut seq_store, channel_mode).await;
                                    usb_write(&mut usb_tx, dtr, "TX: WiZ OFF\r\n").await;
                                }
                                "night" | "n" => {
                                    is_on = true;
                                    send_wiz_command(&mut control, WizButton::Night, &mut seq_store, channel_mode).await;
                                    usb_write(&mut usb_tx, dtr, "TX: WiZ NIGHT\r\n").await;
                                }
                                "up" | "+" => {
                                    send_wiz_command(&mut control, WizButton::DimUp, &mut seq_store, channel_mode).await;
                                    usb_write(&mut usb_tx, dtr, "TX: WiZ BRIGHTNESS UP\r\n").await;
                                }
                                "down" | "-" => {
                                    send_wiz_command(&mut control, WizButton::DimDown, &mut seq_store, channel_mode).await;
                                    usb_write(&mut usb_tx, dtr, "TX: WiZ BRIGHTNESS DOWN\r\n").await;
                                }
                                "p1" => {
                                    is_on = true;
                                    send_wiz_command(&mut control, WizButton::Preset1, &mut seq_store, channel_mode).await;
                                    usb_write(&mut usb_tx, dtr, "TX: WiZ PRESET 1\r\n").await;
                                }
                                "p2" => {
                                    is_on = true;
                                    send_wiz_command(&mut control, WizButton::Preset2, &mut seq_store, channel_mode).await;
                                    usb_write(&mut usb_tx, dtr, "TX: WiZ PRESET 2\r\n").await;
                                }
                                "p3" => {
                                    is_on = true;
                                    send_wiz_command(&mut control, WizButton::Preset3, &mut seq_store, channel_mode).await;
                                    usb_write(&mut usb_tx, dtr, "TX: WiZ PRESET 3\r\n").await;
                                }
                                "p4" => {
                                    is_on = true;
                                    send_wiz_command(&mut control, WizButton::Preset4, &mut seq_store, channel_mode).await;
                                    usb_write(&mut usb_tx, dtr, "TX: WiZ PRESET 4\r\n").await;
                                }
                                "pair" => {
                                    usb_write(&mut usb_tx, dtr, "Pairing: sending 10x ON packets...\r\n").await;
                                    for _ in 0..10 {
                                        send_wiz_command(&mut control, WizButton::On, &mut seq_store, channel_mode).await;
                                        Timer::after(Duration::from_millis(150)).await;
                                    }
                                    usb_write(&mut usb_tx, dtr, "Pairing burst done.\r\n").await;
                                }
                                "ch sweep" => {
                                    channel_mode = ChannelMode::Primary;
                                    usb_write(&mut usb_tx, dtr, "Channel mode: sweep 1, 6, 11\r\n").await;
                                }
                                "ch all" => {
                                    channel_mode = ChannelMode::All;
                                    usb_write(&mut usb_tx, dtr, "Channel mode: sweep all 1..13\r\n").await;
                                }
                                "scan" => {
                                    usb_write(&mut usb_tx, dtr, "Scanning Wi-Fi channels...\r\n").await;
                                    drop(rx_frames);
                                    {
                                        let mut scanner = control.scan(ScanOptions::default()).await;
                                        while let Some(bss) = scanner.next().await {
                                            let ssid = core::str::from_utf8(&bss.ssid[..bss.ssid_len as usize])
                                                .unwrap_or("<non-utf8>");
                                            let ch = if bss.ctl_ch != 0 {
                                                bss.ctl_ch
                                            } else {
                                                (bss.chanspec & 0xFF) as u8
                                            };
                                            out.clear();
                                            let _ = writeln!(out, "  ch={:<2} rssi={:<4} ssid={}\r", ch, bss.rssi, ssid);
                                            usb_write(&mut usb_tx, dtr, out.as_str()).await;
                                        }
                                    }
                                    rx_frames = control.listen_action_frames();
                                    match channel_mode {
                                        ChannelMode::Single(ch) => control.set_channel(ch).await,
                                        _ => control.set_channel(1).await,
                                    }
                                    usb_write(&mut usb_tx, dtr, "Scan done.\r\n").await;
                                }
                                "seq" => {
                                    out.clear();
                                    let _ = writeln!(
                                        out,
                                        "seq={} (flash checkpoint={})\r",
                                        seq_store.current(),
                                        seq_store.checkpoint()
                                    );
                                    usb_write(&mut usb_tx, dtr, out.as_str()).await;
                                }
                                _ if cmd.starts_with("seq ") => {
                                    if let Ok(new_seq) = cmd[4..].trim().parse::<u32>() {
                                        seq_store.set_seq(new_seq);
                                        out.clear();
                                        let _ = writeln!(
                                            out,
                                            "seq set to {} (flash checkpoint={})\r",
                                            seq_store.current(),
                                            seq_store.checkpoint()
                                        );
                                        usb_write(&mut usb_tx, dtr, out.as_str()).await;
                                    } else {
                                        usb_write(&mut usb_tx, dtr, "Invalid seq number\r\n").await;
                                    }
                                }
                                "listen" => {
                                    listen_rx = !listen_rx;
                                    usb_write(
                                        &mut usb_tx,
                                        dtr,
                                        if listen_rx { "RX sniff: ON\r\n" } else { "RX sniff: OFF\r\n" },
                                    )
                                    .await;
                                }
                                "mac" => {
                                    let mac = control.address().await;
                                    out.clear();
                                    let _ = writeln!(
                                        out,
                                        "MAC: {:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}\r",
                                        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
                                    );
                                    usb_write(&mut usb_tx, dtr, out.as_str()).await;
                                }
                                "bootsel" => {
                                    usb_write(&mut usb_tx, dtr, "Rebooting to BOOTSEL...\r\n").await;
                                    Timer::after(Duration::from_millis(50)).await;
                                    embassy_rp::rom_data::reset_to_usb_boot(0, 0);
                                }
                                "help" | "?" => {
                                    usb_write(&mut usb_tx, dtr, HELP_TEXT).await;
                                }
                                _ if cmd.starts_with("setmac ") => {
                                    if let Some(mac) = parse_mac(&cmd[7..]) {
                                        control.set_mac_address(mac).await;
                                        match channel_mode {
                                            ChannelMode::Single(ch) => control.set_channel(ch).await,
                                            _ => control.set_channel(1).await,
                                        }
                                        let actual = control.address().await;
                                        out.clear();
                                        let _ = writeln!(
                                            out,
                                            "MAC set to: {:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}\r",
                                            actual[0], actual[1], actual[2], actual[3], actual[4], actual[5]
                                        );
                                        usb_write(&mut usb_tx, dtr, out.as_str()).await;
                                    } else {
                                        usb_write(&mut usb_tx, dtr, "Invalid MAC. Format: XX:XX:XX:XX:XX:XX\r\n").await;
                                    }
                                }
                                _ if cmd.starts_with("ch ") => {
                                    if let Ok(ch) = cmd[3..].trim().parse::<u8>() {
                                        if (1..=13).contains(&ch) {
                                            channel_mode = ChannelMode::Single(ch);
                                            control.set_channel(ch).await;
                                            out.clear();
                                            let _ = writeln!(out, "Channel locked to {}\r", ch);
                                            usb_write(&mut usb_tx, dtr, out.as_str()).await;
                                        } else {
                                            usb_write(&mut usb_tx, dtr, "Invalid channel (1..13)\r\n").await;
                                        }
                                    }
                                }
                                _ => {
                                    usb_write(&mut usb_tx, dtr, "Unknown command. Type 'help'.\r\n").await;
                                }
                            }
                            cmd_len = 0;
                            usb_write(&mut usb_tx, dtr, "> ").await;
                        } else {
                            usb_write(&mut usb_tx, dtr, "\r\n> ").await;
                        }
                    } else if b == 0x08 || b == 0x7F {
                        if cmd_len > 0 {
                            cmd_len -= 1;
                            usb_write(&mut usb_tx, dtr, "\x08 \x08").await;
                        }
                    } else if (0x20..=0x7E).contains(&b) && cmd_len < cmd_buf.len() {
                        cmd_buf[cmd_len] = b;
                        cmd_len += 1;
                        if dtr {
                            let echo = [b];
                            let _ = usb_tx.write_packet(&echo).await;
                        }
                    }
                }
            }
            Either4::Second(()) => {
                let dtr = usb_ctrl.dtr();
                if dtr && !prev_dtr {
                    cmd_len = 0;
                    usb_write(&mut usb_tx, true, HELP_TEXT).await;
                }
                prev_dtr = dtr;
            }
            Either4::Third(action) => {
                let (btn, label) = match action {
                    ButtonAction::TogglePower => {
                        is_on = !is_on;
                        if is_on {
                            (WizButton::On, "[BTN] TX: WiZ ON\r\n")
                        } else {
                            (WizButton::Off, "[BTN] TX: WiZ OFF\r\n")
                        }
                    }
                    ButtonAction::DimUp => (WizButton::DimUp, "[BTN] TX: WiZ BRIGHTNESS UP\r\n"),
                    ButtonAction::DimDown => (WizButton::DimDown, "[BTN] TX: WiZ BRIGHTNESS DOWN\r\n"),
                    ButtonAction::Preset1 => {
                        is_on = true;
                        (WizButton::Preset1, "[BTN] TX: WiZ PRESET 1\r\n")
                    }
                    ButtonAction::Preset2 => {
                        is_on = true;
                        (WizButton::Preset2, "[BTN] TX: WiZ PRESET 2\r\n")
                    }
                    ButtonAction::Preset3 => {
                        is_on = true;
                        (WizButton::Preset3, "[BTN] TX: WiZ PRESET 3\r\n")
                    }
                    ButtonAction::Preset4 => {
                        is_on = true;
                        (WizButton::Preset4, "[BTN] TX: WiZ PRESET 4\r\n")
                    }
                };
                send_wiz_command(&mut control, btn, &mut seq_store, channel_mode).await;
                usb_write(&mut usb_tx, usb_ctrl.dtr(), label).await;
            }
            Either4::Fourth(Some(frame)) => {
                if listen_rx && usb_ctrl.dtr() {
                    out.clear();
                    if let Some((ver, payload)) = decode_frame(frame.data()) {
                        let _ = writeln!(
                            out,
                            "\r\n[ESP-NOW RX] src={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} ch={} rssi={} ver={} len={}\r",
                            frame.src[0], frame.src[1], frame.src[2], frame.src[3], frame.src[4], frame.src[5],
                            frame.channel, frame.rssi, ver, payload.len()
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "\r\n[ACTFRAME RX] src={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} ch={} rssi={} len={}\r",
                            frame.src[0], frame.src[1], frame.src[2], frame.src[3], frame.src[4], frame.src[5],
                            frame.channel, frame.rssi, frame.data().len()
                        );
                    }
                    usb_write(&mut usb_tx, true, out.as_str()).await;
                }
            }
            Either4::Fourth(None) => {}
        }
    }
}
