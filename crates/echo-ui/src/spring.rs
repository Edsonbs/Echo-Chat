//! Damped Harmonic Oscillator (*Spring Physics*) engine for 120/144+ Hz UI micro-animations.
//!
//! Solves `x'' = -omega^2 * (x - target) - 2 * zeta * omega * x'`
//! and automatically enters a quiescent rest state once energy falls below threshold,
//! ensuring **0% CPU consumption in idle**.

/// Configuration preset for a damped harmonic spring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringConfig {
    /// Angular natural frequency (`omega`) in rad/s (controls responsiveness).
    pub angular_frequency: f32,
    /// Damping ratio $\zeta$ ($\zeta = 1.0$ is critically damped; $\zeta \in [0.75, 0.92]$ gives organic bounce).
    pub damping_ratio: f32,
    /// Rest position tolerance below which the spring snaps to target and sleeps.
    pub rest_epsilon: f32,
}

impl SpringConfig {
    /// Snappy critically-damped preset for sliding thread drawers (`Hilos`) and context menus.
    pub const SNAPPY_DRAWER: Self = Self {
        angular_frequency: 26.0,
        damping_ratio: 0.92,
        rest_epsilon: 0.001,
    };

    /// Silky critically-damped glide preset for collapsing/expanding the left sidebar island
    /// with zero negative overshoot and smooth deceleration at 60/120/144/240+ Hz.
    pub const SIDEBAR_GLIDE: Self = Self {
        angular_frequency: 19.5,
        damping_ratio: 0.98,
        rest_epsilon: 0.001,
    };

    /// Smooth critically-damped preset matching `SIDEBAR_GLIDE` for gliding a newly sent
    /// message from the composer bar up into its outgoing conversation bubble.
    pub const MESSAGE_SEND: Self = Self {
        angular_frequency: 21.0,
        damping_ratio: 0.96,
        rest_epsilon: 0.003,
    };

    /// Tactile critically-damped preset for zoom/expand in-out modals, image lightbox,
    /// and composer reply banner slide transitions (zero negative overshoot, silky 60/144+ Hz).
    pub const MODAL_POP: Self = Self {
        angular_frequency: 23.0,
        damping_ratio: 0.96,
        rest_epsilon: 0.003,
    };

    /// Silky critically-damped shared-element morph preset (~320 ms, sub-pixel rest precision)
    /// for gliding a clicked button/element smoothly to screen center while expanding into its menu,
    /// and landing back within `< 0.5 px` of its exact origin on close.
    pub const HERO_MORPH: Self = Self {
        angular_frequency: 17.0,
        damping_ratio: 0.98,
        rest_epsilon: 0.000_8,
    };

    /// Smooth critically-damped directional slide preset (~300 ms, zero bounce) for chat-to-chat
    /// vertical slides and top-tab horizontal workspace slides.
    pub const SLIDE_GLIDE: Self = Self {
        angular_frequency: 18.5,
        damping_ratio: 0.98,
        rest_epsilon: 0.000_8,
    };

    /// Fluid pill focus indicator glide preset for sliding the active circular highlight smoothly
    /// across top navigation icons.
    pub const NAV_PILL_GLIDE: Self = Self {
        angular_frequency: 21.5,
        damping_ratio: 0.92,
        rest_epsilon: 0.001,
    };

    /// Organic under-damped preset for 3D spatial room avatar rings and acoustic waves.
    pub const ACOUSTIC_WAVE: Self = Self {
        angular_frequency: 18.0,
        damping_ratio: 0.78,
        rest_epsilon: 0.001,
    };

    /// Smooth critically-damped glide for existing call mosaic tiles resizing & repositioning to make room.
    pub const MOSAIC_TILE: Self = Self {
        angular_frequency: 17.5,
        damping_ratio: 0.88,
        rest_epsilon: 0.000_8,
    };

    /// Under-damped gravitational drop-in with crisp mini-bounce for newly arriving call
    /// participants and freshly started screen-share tiles dropping from above into the mosaic.
    pub const MOSAIC_TILE_DROP: Self = Self {
        angular_frequency: 17.5,
        damping_ratio: 0.62,
        rest_epsilon: 0.000_8,
    };

    /// Pixel-space organic gravity & inertia preset for the floating Picture-in-Picture camera
    /// snapping cleanly to screen corners after drag-and-release.
    pub const PIP_GRAVITY: Self = Self {
        angular_frequency: 16.5,
        damping_ratio: 0.78,
        rest_epsilon: 0.35,
    };

    /// Under-damped gravitational drop with playful mini-bounce for the top active-call pill.
    pub const CALL_PILL_DROP: Self = Self {
        angular_frequency: 20.0,
        damping_ratio: 0.58,
        rest_epsilon: 0.001,
    };

    /// Elastic sideways shift with soft mini-bounce for the top navigation pill making room
    /// for the incoming call pill (and bouncing smoothly back to center on hangup).
    pub const CALL_PILL_SHIFT: Self = Self {
        angular_frequency: 17.5,
        damping_ratio: 0.60,
        rest_epsilon: 0.001,
    };

    /// Expressive curved flight with subtle arrival bounce for outgoing text, image, and voice
    /// messages soaring from the composer bar to their destination in the chat feed.
    pub const MESSAGE_SEND_ARC: Self = Self {
        angular_frequency: 14.5,
        damping_ratio: 0.66,
        rest_epsilon: 0.001,
    };

    /// Smooth shared-element morph preset for call dock dropdown popovers emerging from their trigger button.
    pub const DROPDOWN_MORPH: Self = Self {
        angular_frequency: 19.5,
        damping_ratio: 0.85,
        rest_epsilon: 0.001,
    };

    /// Smooth continuous resize preset so responsive panel dimensions ease organically while resizing.
    pub const LAYOUT_SMOOTH: Self = Self {
        angular_frequency: 18.0,
        damping_ratio: 0.94,
        rest_epsilon: 0.25,
    };

    /// Crisp edge-reveal bounce preset for floating fullscreen banners, top/bottom edge reveal
    /// chevrons, and the collapsible bottom call controls dock arriving with a silky mini-bounce.
    pub const EDGE_BOUNCE: Self = Self {
        angular_frequency: 19.0,
        damping_ratio: 0.64,
        rest_epsilon: 0.001,
    };
}

impl Default for SpringConfig {
    fn default() -> Self {
        Self::SNAPPY_DRAWER
    }
}

/// 1D damped harmonic oscillator state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DampedSpring {
    position: f32,
    velocity: f32,
    target: f32,
    config: SpringConfig,
}

impl DampedSpring {
    /// Creates a new spring at rest at `initial_value`.
    #[must_use]
    pub const fn new(initial_value: f32, config: SpringConfig) -> Self {
        Self {
            position: initial_value,
            velocity: 0.0,
            target: initial_value,
            config,
        }
    }

    /// Updates the spring's damping/frequency preset (e.g. bouncy on enter, critically damped on hide).
    pub fn set_config(&mut self, config: SpringConfig) {
        self.config = config;
    }

    /// Current interpolated position $x(t)$.
    #[must_use]
    pub const fn value(&self) -> f32 {
        self.position
    }

    /// Current target position $x_{\text{target}}$.
    #[must_use]
    pub const fn target(&self) -> f32 {
        self.target
    }

    /// Sets a new target value, waking the oscillator if `new_target != self.position`.
    pub fn set_target(&mut self, new_target: f32) {
        self.target = new_target;
    }

    /// Teleports position and target immediately to `val` with zero velocity (used while directly dragging).
    pub fn set_immediate(&mut self, val: f32) {
        self.position = val;
        self.target = val;
        self.velocity = 0.0;
    }

    /// Injects an initial release velocity (e.g. pointer flick momentum for PiP corner gravity).
    pub fn set_velocity(&mut self, velocity: f32) {
        self.velocity = velocity;
    }

    /// Adds an impulse to the spring's current velocity (e.g. scroll inertia momentum).
    pub fn add_velocity(&mut self, delta_v: f32) {
        self.velocity = (self.velocity + delta_v).clamp(-3_200.0, 3_200.0);
    }

    /// Current instantaneous velocity $x'(t)$.
    #[must_use]
    pub const fn velocity(&self) -> f32 {
        self.velocity
    }

    /// Returns `true` if the spring has settled at `target` and requires zero CPU frame ticks.
    #[must_use]
    pub fn is_at_rest(&self) -> bool {
        (self.position - self.target).abs() <= self.config.rest_epsilon
            && self.velocity.abs() <= self.config.rest_epsilon
    }

    /// Advances the oscillator by `dt_seconds` (frame-rate independent up to 360+ Hz).
    pub fn step(&mut self, dt_seconds: f32) {
        if self.is_at_rest() {
            self.position = self.target;
            self.velocity = 0.0;
            return;
        }

        let dt = dt_seconds.clamp(0.000_05, 0.033_3);
        let omega = self.config.angular_frequency;
        let zeta = self.config.damping_ratio;

        let displacement = self.position - self.target;
        let spring_force = -(omega * omega) * displacement;
        let damping_force = -2.0 * zeta * omega * self.velocity;
        let acceleration = spring_force + damping_force;

        self.velocity = acceleration.mul_add(dt, self.velocity);
        self.position = self.velocity.mul_add(dt, self.position);

        if self.is_at_rest() {
            self.position = self.target;
            self.velocity = 0.0;
        }
    }
}
