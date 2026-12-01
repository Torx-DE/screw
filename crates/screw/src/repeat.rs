//! Client-side key repeat. Wayland sends one press and one release; the
//! client is responsible for repeating while the key is held.

use std::time::{Duration, Instant};

/// Delay before the first repeat, and the interval between repeats (30 Hz).
pub const REPEAT_DELAY: Duration = Duration::from_millis(400);
pub const REPEAT_INTERVAL: Duration = Duration::from_millis(33);

#[derive(Default)]
pub struct KeyRepeat {
    held: Option<Held>,
}

struct Held {
    code: u32,
    bytes: Vec<u8>,
    next: Instant,
}

impl KeyRepeat {
    /// A key went down. Keys that produce no bytes (Shift, Ctrl, ...) are
    /// ignored so holding a modifier does not cancel a repeating key.
    pub fn press(&mut self, code: u32, bytes: Vec<u8>, now: Instant) {
        if bytes.is_empty() {
            return;
        }
        self.held = Some(Held { code, bytes, next: now + REPEAT_DELAY });
    }

    /// A key went up; stops repeating only if it is the repeating key.
    pub fn release(&mut self, code: u32) {
        if self.held.as_ref().is_some_and(|h| h.code == code) {
            self.held = None;
        }
    }

    pub fn cancel(&mut self) {
        self.held = None;
    }

    /// Bytes to send now, if a repeat is due. Schedules the next one.
    pub fn due(&mut self, now: Instant) -> Option<Vec<u8>> {
        let h = self.held.as_mut()?;
        if now < h.next {
            return None;
        }
        h.next = now + REPEAT_INTERVAL;
        Some(h.bytes.clone())
    }

    /// How long the event loop may sleep, capped at `max_ms`.
    pub fn timeout_ms(&self, now: Instant, max_ms: i32) -> i32 {
        match &self.held {
            None => max_ms,
            Some(h) => {
                let wait = h.next.saturating_duration_since(now).as_millis() as i32;
                wait.clamp(1, max_ms)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_after_delay_then_at_interval() {
        let t0 = Instant::now();
        let mut r = KeyRepeat::default();
        r.press(14, b"\x7f".to_vec(), t0);
        assert_eq!(r.due(t0 + Duration::from_millis(399)), None);
        assert_eq!(r.due(t0 + REPEAT_DELAY), Some(b"\x7f".to_vec()));
        assert_eq!(r.due(t0 + REPEAT_DELAY + Duration::from_millis(10)), None);
        assert!(r.due(t0 + REPEAT_DELAY + REPEAT_INTERVAL).is_some());
    }

    #[test]
    fn release_of_other_key_keeps_repeating_and_own_release_stops() {
        let t0 = Instant::now();
        let mut r = KeyRepeat::default();
        r.press(30, b"a".to_vec(), t0);
        r.release(42); // some other key
        assert!(r.due(t0 + REPEAT_DELAY).is_some());
        r.release(30);
        assert_eq!(r.due(t0 + Duration::from_secs(5)), None);
    }

    #[test]
    fn modifier_press_does_not_replace_held_key() {
        let t0 = Instant::now();
        let mut r = KeyRepeat::default();
        r.press(30, b"a".to_vec(), t0);
        r.press(42, vec![], t0); // Shift: no bytes
        assert_eq!(r.due(t0 + REPEAT_DELAY), Some(b"a".to_vec()));
    }

    #[test]
    fn timeout_shrinks_while_a_key_is_held() {
        let t0 = Instant::now();
        let mut r = KeyRepeat::default();
        assert_eq!(r.timeout_ms(t0, 100), 100);
        r.press(30, b"a".to_vec(), t0);
        assert_eq!(r.timeout_ms(t0, 100), 100); // 400ms away, capped
        assert_eq!(r.timeout_ms(t0 + Duration::from_millis(350), 100), 50);
    }
}
