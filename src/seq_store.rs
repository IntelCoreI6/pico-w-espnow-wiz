//! Wear-leveled persistent sequence counter stored in the last 4 KB sector of RP2040 flash.

use embassy_rp::Peri;
use embassy_rp::flash::{Blocking, ERASE_SIZE, Flash, PAGE_SIZE};
use embassy_rp::peripherals::FLASH;

pub const FLASH_SIZE: usize = 2 * 1024 * 1024;
const SEQ_SECTOR_OFFSET: u32 = (FLASH_SIZE - ERASE_SIZE) as u32;
const SLOT_COUNT: usize = ERASE_SIZE / PAGE_SIZE; // 16 slots per 4 KB sector
const MAGIC: u32 = 0x5749_5A53; // "WIZS"
const CHECKPOINT_STEP: u32 = 32;
const INITIAL_SEQ: u32 = 200;

pub struct SeqStore<'d> {
    flash: Flash<'d, FLASH, Blocking, FLASH_SIZE>,
    seq: u32,
    checkpoint: u32,
    remaining_budget: u32,
    next_slot: usize,
}

impl<'d> SeqStore<'d> {
    pub fn new(flash_periph: Peri<'d, FLASH>) -> Self {
        let mut flash = Flash::<FLASH, Blocking, FLASH_SIZE>::new_blocking(flash_periph);
        let mut last_checkpoint: Option<u32> = None;
        let mut next_slot = SLOT_COUNT;
        let mut buf = [0u8; 16];

        for slot in 0..SLOT_COUNT {
            let off = SEQ_SECTOR_OFFSET + (slot * PAGE_SIZE) as u32;
            if flash.blocking_read(off, &mut buf).is_err() {
                continue;
            }
            let magic = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            let val = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
            let inv = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);

            if magic == MAGIC && inv == !val {
                last_checkpoint = Some(val);
            } else if magic == 0xFFFF_FFFF && val == 0xFFFF_FFFF && inv == 0xFFFF_FFFF {
                if next_slot == SLOT_COUNT {
                    next_slot = slot;
                }
                break;
            }
        }

        let start_seq = last_checkpoint.unwrap_or(INITIAL_SEQ);
        let checkpoint = start_seq.wrapping_add(CHECKPOINT_STEP);

        let mut store = Self {
            flash,
            seq: start_seq,
            checkpoint,
            remaining_budget: CHECKPOINT_STEP,
            next_slot,
        };
        store.write_checkpoint(checkpoint);
        store
    }

    pub fn current(&self) -> u32 {
        self.seq
    }

    pub fn checkpoint(&self) -> u32 {
        self.checkpoint
    }

    pub fn next_seq(&mut self) -> u32 {
        self.seq = self.seq.wrapping_add(1);
        if self.remaining_budget > 0 {
            self.remaining_budget -= 1;
        } else {
            self.checkpoint = self.seq.wrapping_add(CHECKPOINT_STEP - 1);
            self.remaining_budget = CHECKPOINT_STEP - 1;
            self.write_checkpoint(self.checkpoint);
        }
        self.seq
    }

    pub fn set_seq(&mut self, new_seq: u32) {
        self.seq = new_seq;
        self.checkpoint = new_seq.wrapping_add(CHECKPOINT_STEP);
        self.remaining_budget = CHECKPOINT_STEP;
        self.write_checkpoint(self.checkpoint);
    }

    fn write_checkpoint(&mut self, val: u32) {
        if self.next_slot >= SLOT_COUNT {
            let _ = self
                .flash
                .blocking_erase(SEQ_SECTOR_OFFSET, SEQ_SECTOR_OFFSET + ERASE_SIZE as u32);
            self.next_slot = 0;
        }

        let mut page = [0xFFu8; PAGE_SIZE];
        page[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        page[4..8].copy_from_slice(&val.to_le_bytes());
        page[8..12].copy_from_slice(&(!val).to_le_bytes());

        let off = SEQ_SECTOR_OFFSET + (self.next_slot * PAGE_SIZE) as u32;
        if self.flash.blocking_write(off, &page).is_ok() {
            self.next_slot += 1;
        }
    }
}
