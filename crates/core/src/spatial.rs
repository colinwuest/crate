//! Positional panning and distance attenuation through the X3DAudio library
//! that ships with Windows, configured the way ACRE2 configures it.

pub type Vec3 = [f32; 3];

/// How loudness falls off with distance.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Falloff {
    /// Inverse square, unattenuated up to `scale` metres.
    InverseSquare { scale: f32 },
    /// ACRE2's tabulated curve: flat to 8 m, then (8.333/d)^2, silent at 150 m.
    Table { scale: f32 },
}

pub struct Source {
    pub position: Vec3,
    pub facing: Vec3,
    pub falloff: Falloff,
}

pub struct Listener {
    pub position: Vec3,
    pub facing: Vec3,
}

/// Windows speaker mask for a device channel count.
pub fn speaker_mask(channels: usize) -> u32 {
    match channels {
        1 => 0x4,
        2 => 0x3,
        3 => 0xB,
        4 => 0x33,
        6 => 0x3F,
        8 => 0x63F,
        n => (1u32 << n.min(18)) - 1,
    }
}

fn up_vector(f: Vec3) -> Vec3 {
    let elev = f[1].asin() + std::f32::consts::FRAC_PI_2;
    let dir = f[0].atan2(f[2]);
    [elev.cos() * dir.sin(), elev.sin(), elev.cos() * dir.cos()]
}

#[cfg(windows)]
pub use imp::Spatializer;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::null_mut;

    // The Windows header declares all of these with one-byte packing.
    #[repr(C, packed)]
    struct Curve {
        points: *const [f32; 2],
        count: u32,
    }
    #[repr(C, packed)]
    struct Cone {
        v: [f32; 8],
    }
    #[repr(C, packed)]
    struct RawListener {
        front: Vec3,
        top: Vec3,
        position: Vec3,
        velocity: Vec3,
        cone: *const Cone,
    }
    #[repr(C, packed)]
    struct RawEmitter {
        cone: *const Cone,
        front: Vec3,
        top: Vec3,
        position: Vec3,
        velocity: Vec3,
        inner_radius: f32,
        inner_radius_angle: f32,
        channels: u32,
        channel_radius: f32,
        azimuths: *const f32,
        volume_curve: *const Curve,
        other_curves: [*const Curve; 4],
        curve_scale: f32,
        doppler_scale: f32,
    }
    #[repr(C, packed)]
    struct RawSettings {
        matrix: *mut f32,
        delays: *mut f32,
        src: u32,
        dst: u32,
        out: [f32; 5],
        distance: f32,
        velocities: [f32; 2],
    }

    type Initialize = unsafe extern "C" fn(u32, f32, *mut u8) -> i32;
    type Calculate = unsafe extern "C" fn(*const u8, *const RawListener, *const RawEmitter, u32, *mut RawSettings);

    pub struct Spatializer {
        _library: libloading::Library,
        initialize: Initialize,
        calculate: Calculate,
        handle: [u8; 20],
        channels: usize,
        table: Box<[[f32; 2]; 151]>,
    }

    impl Spatializer {
        pub fn new() -> Result<Self, String> {
            Self::load("xaudio2_9.dll").map_err(|e| format!("cannot load X3DAudio: {e}"))
        }

        pub(super) fn load(library: &str) -> Result<Self, libloading::Error> {
            use libloading::os::windows::{Library, LOAD_LIBRARY_SEARCH_SYSTEM32};
            let library = unsafe { Library::load_with_flags(library, LOAD_LIBRARY_SEARCH_SYSTEM32) }?;
            let library = libloading::Library::from(library);
            let initialize = *unsafe { library.get::<Initialize>(b"X3DAudioInitialize\0") }?;
            let calculate = *unsafe { library.get::<Calculate>(b"X3DAudioCalculate\0") }?;
            let mut table = Box::new([[0.0f32; 2]; 151]);
            for (d, p) in table.iter_mut().enumerate() {
                // Rounded to six places, like the table it reproduces.
                let v = if d < 9 { 1.0 } else { (69.4445 / (d * d) as f64 * 1e6).round() / 1e6 };
                *p = [d as f32, v as f32];
            }
            table[150][1] = 0.0;
            let mut s = Self { _library: library, initialize, calculate, handle: [0; 20], channels: 0, table };
            s.set_channels(2);
            Ok(s)
        }

        fn set_channels(&mut self, channels: usize) {
            unsafe { (self.initialize)(speaker_mask(channels), 343.5, self.handle.as_mut_ptr()) };
            self.channels = channels;
        }

        /// Fills `matrix` with one gain per output channel; returns the distance.
        pub fn gains(&mut self, listener: &Listener, source: &Source, matrix: &mut [f32]) -> f32 {
            if matrix.len() != self.channels {
                self.set_channels(matrix.len());
            }
            const PI: f32 = std::f32::consts::PI;
            let cone = Cone { v: [PI / 4.0, PI / 2.0, 1.2, 1.0, 0.0, 0.0, 0.0, 0.0] };
            let curve = Curve { points: self.table.as_ptr(), count: 151 };
            let (volume_curve, curve_scale) = match source.falloff {
                Falloff::InverseSquare { scale } => (null_mut::<Curve>() as *const Curve, scale),
                Falloff::Table { scale } => (&curve as *const Curve, scale),
            };
            let raw_listener = RawListener {
                front: listener.facing,
                top: up_vector(listener.facing),
                position: listener.position,
                velocity: [0.0; 3],
                cone: null_mut::<c_void>() as *const Cone,
            };
            let raw_emitter = RawEmitter {
                cone: &cone,
                front: source.facing,
                top: up_vector(source.facing),
                position: source.position,
                velocity: [0.0; 3],
                inner_radius: 2.0,
                inner_radius_angle: PI / 4.0,
                channels: 1,
                channel_radius: 1.0,
                azimuths: null_mut(),
                volume_curve,
                other_curves: [null_mut(); 4],
                curve_scale: curve_scale.max(f32::MIN_POSITIVE),
                doppler_scale: 1.0,
            };
            let mut settings = RawSettings {
                matrix: matrix.as_mut_ptr(),
                delays: null_mut(),
                src: 1,
                dst: matrix.len() as u32,
                out: [0.0; 5],
                distance: 0.0,
                velocities: [0.0; 2],
            };
            const MATRIX: u32 = 0x1;
            const EMITTER_ANGLE: u32 = 0x20;
            unsafe {
                (self.calculate)(
                    self.handle.as_ptr(),
                    &raw_listener,
                    &raw_emitter,
                    MATRIX | EMITTER_ANGLE,
                    &mut settings,
                )
            };
            settings.distance
        }
    }
}

/// Non-Windows builds exist only so the server workspace compiles there.
#[cfg(not(windows))]
pub struct Spatializer;

#[cfg(not(windows))]
impl Spatializer {
    pub fn new() -> Result<Self, String> {
        Ok(Self)
    }

    pub fn gains(&mut self, _: &Listener, _: &Source, matrix: &mut [f32]) -> f32 {
        let _ = up_vector([0.0, 0.0, 1.0]);
        matrix.fill(1.0);
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speakers_of_any_number() {
        assert_eq!(speaker_mask(2), 0x3);
        assert_eq!(speaker_mask(5), 0x1F);
        assert_eq!(speaker_mask(40), 0x3FFFF);
    }

    #[cfg(windows)]
    #[test]
    fn a_library_that_is_missing_or_another_is_an_error() {
        assert!(Spatializer::load("no-such-library.dll").is_err());
        assert!(Spatializer::load("kernel32.dll").is_err());
        assert!(Spatializer::new().is_ok());
    }
}
