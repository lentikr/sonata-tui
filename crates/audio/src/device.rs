//! Device handles stay on the decoder thread (not all CPAL streams are Send).
use crate::output::{Controls, Output};
use std::sync::Arc;

pub(crate) struct Device {
    pub output: Arc<Output>,
    #[cfg(feature = "audio-output")]
    _stream: cpal::Stream,
}

#[cfg(not(feature = "audio-output"))]
pub(crate) fn open(_: Arc<Controls>) -> Option<Device> {
    None
}

#[cfg(feature = "audio-output")]
pub(crate) fn open(controls: Arc<Controls>) -> Option<Device> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::SampleFormat;

    let device = cpal::default_host().default_output_device()?;
    let config = device.default_output_config().ok()?;
    let rate = config.sample_rate().0;
    let channels = config.channels() as usize;
    if rate == 0 || channels == 0 {
        return None;
    }
    let output = Output::new(rate, channels, controls);
    let stream_config = config.config();
    let stream = match config.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &stream_config, &output),
        SampleFormat::F64 => build::<f64>(&device, &stream_config, &output),
        SampleFormat::I16 => build::<i16>(&device, &stream_config, &output),
        SampleFormat::I32 => build::<i32>(&device, &stream_config, &output),
        SampleFormat::U16 => build::<u16>(&device, &stream_config, &output),
        _ => return None,
    }
    .ok()?;
    stream.play().ok()?;
    Some(Device {
        output,
        _stream: stream,
    })
}

#[cfg(feature = "audio-output")]
fn build<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    output: &Arc<Output>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    use cpal::traits::DeviceTrait;
    use std::sync::atomic::Ordering;

    let audio = output.clone();
    let errors = output.clone();
    let mut last = None;
    device.build_output_stream(
        config,
        move |data: &mut [T], info| {
            let ts = info.timestamp();
            let latency = ts.playback.duration_since(&ts.callback).unwrap_or_default();
            let now = std::time::Instant::now();
            if let Some((at, period)) = last {
                audio.observe_interval(now.saturating_duration_since(at), period);
            }
            let period = audio.render(data, T::from_sample, latency);
            last = (!period.is_zero()).then_some((now, period));
        },
        move |_| {
            errors.device_errors.fetch_add(1, Ordering::Relaxed);
        },
        None,
    )
}
