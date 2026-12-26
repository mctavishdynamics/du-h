//! The loudspeaker of a video that plays in the window.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use drive_daemon::reel::{Clock, Sound};

/// How loud it is, from 0 to 100.
pub type Volume = Arc<AtomicU32>;

/// How much louder or softer a sample gets. The ear hears steps and not
/// amounts, so a half is a quarter.
fn gain(percent: u32) -> f32 {
    let part = percent.min(100) as f32 / 100.;
    part * part
}

/// Plays until it is dropped.
#[cfg(target_os = "linux")]
pub struct Speaker(#[allow(dead_code)] cpal::Stream);

#[cfg(target_os = "linux")]
impl Speaker {
    /// `from` is the place in the video where this sound begins.
    pub fn start(sound: Arc<Sound>, clock: Arc<Clock>, from: f64, volume: Volume) -> Result<Self, String> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let device = cpal::default_host().default_output_device().ok_or("no device")?;
        let config = cpal::StreamConfig { channels: 2, sample_rate: drive_daemon::reel::RATE, buffer_size: cpal::BufferSize::Default };
        let next = move |out: &mut [i16], info: &cpal::OutputCallbackInfo| {
            let when = info.timestamp();
            // It is heard only after what the device has already.
            let later = when.playback.duration_since(when.callback).as_secs_f64().min(1.);
            sound.fill(out, clock.runs().then(|| clock.now() - from + later));
            let by = gain(volume.load(Ordering::Relaxed));
            out.iter_mut().for_each(|s| *s = (f32::from(*s) * by) as i16);
        };
        let whole = {
            let next = next.clone();
            device.build_output_stream(config, move |out: &mut [i16], info| next(out, info), |_| (), None)
        };
        // Some devices take only the other form.
        let stream = whole.or_else(|_| {
            let (next, mut block) = (next, Vec::new());
            device.build_output_stream(config, move |out: &mut [f32], info| {
                block.resize(out.len(), 0);
                next(&mut block, info);
                out.iter_mut().zip(&block).for_each(|(o, s)| *o = f32::from(*s) / 32768.);
            }, |_| (), None)
        }).map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self(stream))
    }
}

/// Another program plays on the other systems.
#[cfg(not(target_os = "linux"))]
pub struct Speaker;

#[cfg(not(target_os = "linux"))]
impl Speaker {
    pub fn start(_: Arc<Sound>, _: Arc<Clock>, _: f64, volume: Volume) -> Result<Self, String> {
        let _ = gain(volume.load(Ordering::Relaxed));
        Err("no device".into())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_half_is_a_quarter() {
        assert_eq!([0, 50, 100, 300].map(super::gain), [0., 0.25, 1., 1.]);
    }
}
