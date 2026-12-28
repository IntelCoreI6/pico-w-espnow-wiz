const DEBOUNCE_TICKS: u8 = 4;
const REPEAT_DELAY_TICKS: u16 = 45;
const REPEAT_INTERVAL_TICKS: u16 = 30;

#[derive(Clone, Copy)]
pub struct ButtonState {
    candidate_pressed: bool,
    candidate_ticks: u8,
    pressed: bool,
    held_ticks: u16,
}

impl ButtonState {
    pub const fn new() -> Self {
        Self {
            candidate_pressed: false,
            candidate_ticks: 0,
            pressed: false,
            held_ticks: 0,
        }
    }

    pub fn update(&mut self, raw_pressed: bool, repeatable: bool) -> bool {
        if raw_pressed != self.candidate_pressed {
            self.candidate_pressed = raw_pressed;
            self.candidate_ticks = 1;
        } else {
            self.candidate_ticks = self.candidate_ticks.saturating_add(1);
        }

        if self.candidate_ticks >= DEBOUNCE_TICKS && self.candidate_pressed != self.pressed {
            self.pressed = self.candidate_pressed;
            self.held_ticks = 0;
            return self.pressed;
        }

        if !self.pressed {
            return false;
        }

        if !repeatable {
            self.held_ticks = self.held_ticks.saturating_add(1);
            return false;
        }

        self.held_ticks += 1;
        if self.held_ticks >= REPEAT_DELAY_TICKS + REPEAT_INTERVAL_TICKS {
            self.held_ticks = REPEAT_DELAY_TICKS;
            return true;
        }
        self.held_ticks == REPEAT_DELAY_TICKS
    }
}

#[cfg(test)]
mod tests {
    use super::ButtonState;

    #[test]
    fn press_and_release_bounce_only_fire_once_per_stable_press() {
        let mut button = ButtonState::new();

        assert!(!button.update(true, false));
        assert!(!button.update(true, false));
        assert!(!button.update(false, false));
        assert!(!button.update(true, false));
        assert!(!button.update(true, false));
        assert!(!button.update(true, false));
        assert!(button.update(true, false));

        assert!(!button.update(false, false));
        assert!(!button.update(true, false));
        for _ in 0..8 {
            assert!(!button.update(true, false));
        }

        for _ in 0..3 {
            assert!(!button.update(false, false));
        }
        assert!(!button.update(true, false));
        for _ in 0..4 {
            assert!(!button.update(true, false));
        }

        for _ in 0..4 {
            assert!(!button.update(false, false));
        }
        for _ in 0..3 {
            assert!(!button.update(true, false));
        }
        assert!(button.update(true, false));
    }

    #[test]
    fn repeatable_button_repeats_after_hold_delay() {
        let mut button = ButtonState::new();

        for _ in 0..3 {
            assert!(!button.update(true, true));
        }
        assert!(button.update(true, true));

        for _ in 0..44 {
            assert!(!button.update(true, true));
        }
        assert!(button.update(true, true));

        for _ in 0..29 {
            assert!(!button.update(true, true));
        }
        assert!(button.update(true, true));

        for _ in 0..4 {
            assert!(!button.update(false, true));
        }
        for _ in 0..50 {
            assert!(!button.update(false, true));
        }
    }
}
