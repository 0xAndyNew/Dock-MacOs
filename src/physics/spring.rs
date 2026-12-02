/// Second-order damped harmonic oscillator used for macOS-style spring physics:
/// hover blend, hide/show dock sliding, drag-and-drop slot parting, and popover scaling.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring {
    pub fn new(initial: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
        }
    }

    /// Snappy yet silky spring for Dock magnification hover entry/exit.
    pub fn macos_hover(initial: f32) -> Self {
        Self::new(initial, 280.0, 26.0)
    }

    /// Crisp glide for drag-and-drop icon reordering.
    pub fn macos_reorder(initial: f32) -> Self {
        Self::new(initial, 340.0, 30.0)
    }

    /// Smooth cubic-feel spring for Dock hide/show and monitor transfer.
    pub fn macos_slide(initial: f32) -> Self {
        Self::new(initial, 210.0, 26.0)
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn snap_to(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    /// Advances the spring using sub-stepped semi-implicit Euler integration so it stays
    /// identically smooth and unconditionally stable across 60Hz, 120Hz, 144Hz, and 240Hz.
    pub fn step(&mut self, dt: f32) -> f32 {
        let clamped_dt = dt.clamp(0.0, 0.05);
        if clamped_dt <= 0.0 || self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return self.value;
        }

        const MAX_SUBSTEP: f32 = 1.0 / 240.0;
        let steps = (clamped_dt / MAX_SUBSTEP).ceil().max(1.0) as u32;
        let sub_dt = clamped_dt / steps as f32;

        for _ in 0..steps {
            let displacement = self.value - self.target;
            let accel = -self.stiffness * displacement - self.damping * self.velocity;
            self.velocity += accel * sub_dt;
            self.value += self.velocity * sub_dt;
        }

        if !self.value.is_finite() || !self.velocity.is_finite() {
            self.snap_to(self.target);
        } else if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
        }

        self.value
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < 0.0008 && self.velocity.abs() < 0.002
    }
}
