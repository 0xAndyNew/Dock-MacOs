use std::f32::consts::PI;

/// Classic macOS periodic hop animation while an application is launching or requesting attention.
#[derive(Debug, Clone)]
pub struct BounceAnimation {
    pub elapsed: f32,
    pub max_duration: f32,
    pub amplitude: f32,
    pub stopping: bool,
    pub single_cycle: bool,
}

impl BounceAnimation {
    /// Continuous launch bounce until the app creates a visible window (capped at 8 seconds).
    pub fn launching(base_icon_size: f32) -> Self {
        Self {
            elapsed: 0.0,
            max_duration: 8.0,
            amplitude: (base_icon_size * 0.46).clamp(18.0, 36.0),
            stopping: false,
            single_cycle: false,
        }
    }

    /// Gentle double-hop when a background app flashes for attention.
    pub fn attention(base_icon_size: f32) -> Self {
        Self {
            elapsed: 0.0,
            max_duration: 1.5,
            amplitude: (base_icon_size * 0.36).clamp(14.0, 28.0),
            stopping: false,
            single_cycle: true,
        }
    }

    /// Crisp single-hop confirmation when pinning an app to the Dock.
    pub fn pin_confirm(base_icon_size: f32) -> Self {
        Self {
            elapsed: 0.0,
            max_duration: 0.56,
            amplitude: (base_icon_size * 0.32).clamp(12.0, 22.0),
            stopping: true,
            single_cycle: true,
        }
    }

    pub fn request_stop(&mut self) {
        self.stopping = true;
    }

    /// Advances the bounce and returns `(offset_upward_px, is_finished)`.
    pub fn step(&mut self, dt: f32) -> (f32, bool) {
        self.elapsed += dt.clamp(0.0, 0.05);

        const HOP_DURATION: f32 = 0.56;
        const REST_DURATION: f32 = 0.14;
        const CYCLE: f32 = HOP_DURATION + REST_DURATION;

        let cycle_pos = self.elapsed % CYCLE;
        let in_rest = cycle_pos >= HOP_DURATION;

        if self.elapsed >= self.max_duration && in_rest {
            return (0.0, true);
        }
        if self.stopping && in_rest {
            return (0.0, true);
        }
        if self.single_cycle && self.elapsed >= CYCLE * 2.0 {
            return (0.0, true);
        }

        if in_rest {
            (0.0, false)
        } else {
            let phase = cycle_pos / HOP_DURATION; // 0..1
            // Parabolic gravity arc (4 * t * (1 - t)) feels more physical than pure sine
            let arc = (4.0 * phase * (1.0 - phase)).powf(0.85);
            // Slight gentle decay if launching for several seconds
            let decay = if self.single_cycle {
                let cycle_idx = (self.elapsed / CYCLE).floor();
                if cycle_idx >= 1.0 { 0.65 } else { 1.0 }
            } else {
                1.0
            };
            (self.amplitude * arc * decay, false)
        }
    }
}

/// Procedural macOS "Poof" smoke cloud played when dragging an icon off the Dock to remove it.
#[derive(Debug, Clone)]
pub struct PoofEffect {
    pub screen_x: f32,
    pub screen_y: f32,
    pub elapsed: f32,
    pub duration: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct PoofPuff {
    pub offset_x: f32,
    pub offset_y: f32,
    pub radius: f32,
    pub opacity: f32,
}

impl PoofEffect {
    pub fn new(screen_x: f32, screen_y: f32) -> Self {
        Self {
            screen_x,
            screen_y,
            elapsed: 0.0,
            duration: 0.44,
        }
    }

    pub fn step(&mut self, dt: f32) -> bool {
        self.elapsed += dt.clamp(0.0, 0.05);
        self.elapsed >= self.duration
    }

    pub fn puffs(&self) -> Vec<PoofPuff> {
        let t = (self.elapsed / self.duration).clamp(0.0, 1.0);
        // Ease-out expansion
        let expand = 1.0 - (1.0 - t).powi(3);
        let fade = if t < 0.25 {
            t / 0.25
        } else {
            (1.0 - (t - 0.25) / 0.75).powf(1.4)
        };

        let mut out = Vec::with_capacity(8);
        // Center cloud core
        out.push(PoofPuff {
            offset_x: 0.0,
            offset_y: -4.0 * expand,
            radius: 14.0 + 18.0 * expand,
            opacity: 0.75 * fade,
        });

        // 7 radial smoke lobes arranged asymmetrically like classic macOS poof
        const LOBES: usize = 7;
        for i in 0..LOBES {
            let angle = (i as f32 / LOBES as f32) * 2.0 * PI + 0.35;
            let dist = (10.0 + (i % 2) as f32 * 5.0) + 22.0 * expand;
            let radius = (10.0 + (i % 3) as f32 * 2.5) * (0.75 + 0.65 * expand);
            out.push(PoofPuff {
                offset_x: angle.cos() * dist,
                offset_y: angle.sin() * dist - 6.0 * expand,
                radius,
                opacity: 0.65 * fade,
            });
        }
        out
    }
}
