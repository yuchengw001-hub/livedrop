//! Platform-independent stage-0 safety and coordinate experiments.
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Screen {
    fn valid(self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite())
            && self.width >= 1.0
            && self.height >= 1.0
            && (self.x + self.width).is_finite()
            && (self.y + self.height).is_finite()
    }
}

/// Coordinates must be in the same unit as each screen's extent (physical or logical).
/// Scale conversion belongs at the platform boundary, never apply it twice here.
pub fn map_point(
    source: Screen,
    target: Screen,
    x: f64,
    y: f64,
) -> Result<(f64, f64), &'static str> {
    if !source.valid() || !target.valid() || !x.is_finite() || !y.is_finite() {
        return Err("invalid screen or coordinate");
    }
    let axis = |p: f64, start: f64, size: f64, dest: f64, dest_size: f64| {
        let ratio = if size == 1.0 {
            0.0
        } else {
            ((p - start) / (size - 1.0)).clamp(0.0, 1.0)
        };
        dest + ratio * (dest_size - 1.0)
    };
    Ok((
        axis(x, source.x, source.width, target.x, target.width),
        axis(y, source.y, source.height, target.y, target.height),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressed {
    Key(u16),
    Mouse(u8),
}

/// Pure model only: callers MUST apply every returned release through the native adapter.
/// Revocation, timeout, explicit return, and disconnect all use the same release path.
#[derive(Default)]
pub struct ControlSession {
    remote: bool,
    held: BTreeSet<Pressed>,
    last_heartbeat: Option<Instant>,
}
impl ControlSession {
    pub fn activate(
        &mut self,
        paired: bool,
        consent: bool,
        now: Instant,
    ) -> Result<(), &'static str> {
        if !paired || !consent {
            return Err("pairing and consent required");
        }
        if self.remote {
            return Err("already controlling peer");
        }
        self.remote = true;
        self.last_heartbeat = Some(now);
        Ok(())
    }
    pub fn press(&mut self, input: Pressed) -> Result<(), &'static str> {
        if !self.remote {
            return Err("local control");
        }
        self.held.insert(input);
        Ok(())
    }
    pub fn release(&mut self, input: Pressed) {
        self.held.remove(&input);
    }
    pub fn heartbeat(&mut self, now: Instant) {
        if self.remote {
            self.last_heartbeat = Some(now);
        }
    }
    pub fn return_local(&mut self) -> Vec<Pressed> {
        self.remote = false;
        self.last_heartbeat = None;
        std::mem::take(&mut self.held).into_iter().collect()
    }
    pub fn tick(&mut self, now: Instant, timeout: Duration) -> Vec<Pressed> {
        if self.remote
            && self
                .last_heartbeat
                .is_some_and(|t| now.saturating_duration_since(t) >= timeout)
        {
            self.return_local()
        } else {
            Vec::new()
        }
    }
    pub fn is_remote(&self) -> bool {
        self.remote
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn screen(w: f64, h: f64) -> Screen {
        Screen {
            x: 0.0,
            y: 0.0,
            width: w,
            height: h,
        }
    }
    #[test]
    fn maps_hidpi_edges_negative_origins_and_clamps() {
        let dst = Screen {
            x: -2560.0,
            ..screen(2560.0, 1440.0)
        };
        assert_eq!(
            map_point(screen(1920.0, 1080.0), dst, 1919.0, 1079.0),
            Ok((-1.0, 1439.0))
        );
        assert_eq!(
            map_point(screen(1920.0, 1080.0), dst, -10.0, 9999.0),
            Ok((-2560.0, 1439.0))
        );
        assert_eq!(
            map_point(screen(1.0, 1.0), dst, 0.0, 0.0),
            Ok((-2560.0, 0.0))
        );
        assert!(map_point(screen(0.0, 10.0), dst, 0.0, 0.0).is_err());
        assert!(map_point(screen(10.0, 10.0), dst, f64::NAN, 0.0).is_err());
    }
    #[test]
    fn disconnect_releases_keys_and_mouse_once() {
        let mut s = ControlSession::default();
        s.activate(true, true, Instant::now()).unwrap();
        s.press(Pressed::Key(17)).unwrap();
        s.press(Pressed::Key(17)).unwrap();
        s.press(Pressed::Mouse(1)).unwrap();
        assert_eq!(s.return_local(), vec![Pressed::Key(17), Pressed::Mouse(1)]);
        assert!(s.return_local().is_empty());
        assert!(s.press(Pressed::Key(1)).is_err());
    }
    #[test]
    fn timeout_and_revocation_fail_closed() {
        let now = Instant::now();
        let mut s = ControlSession::default();
        assert!(s.activate(false, true, now).is_err());
        assert!(s.activate(true, false, now).is_err());
        s.activate(true, true, now).unwrap();
        s.press(Pressed::Key(91)).unwrap();
        assert!(s
            .tick(now + Duration::from_millis(99), Duration::from_millis(100))
            .is_empty());
        assert_eq!(
            s.tick(now + Duration::from_millis(100), Duration::from_millis(100)),
            vec![Pressed::Key(91)]
        );
        assert!(!s.is_remote());
        s.activate(true, true, now).unwrap();
        assert!(s.activate(true, true, now).is_err());
        s.press(Pressed::Mouse(2)).unwrap();
        assert_eq!(s.return_local(), vec![Pressed::Mouse(2)]);
    }
    #[test]
    fn heartbeat_extends_deadline_and_released_key_stays_released() {
        let now = Instant::now();
        let mut s = ControlSession::default();
        s.activate(true, true, now).unwrap();
        s.press(Pressed::Key(1)).unwrap();
        s.release(Pressed::Key(1));
        s.heartbeat(now + Duration::from_secs(1));
        assert!(s
            .tick(now + Duration::from_millis(1500), Duration::from_secs(1))
            .is_empty());
        assert!(s.is_remote());
        assert!(s
            .tick(now + Duration::from_secs(2), Duration::from_secs(1))
            .is_empty());
        assert!(!s.is_remote());
    }
}
