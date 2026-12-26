//! LiveKit'in ses kaynağı ve akışının ses iş parçacığına uyarlanması.

use std::{
    borrow::Cow,
    pin::Pin,
    task::{Context, Poll, Waker},
};

use futures_util::Stream;
use livekit::webrtc::{
    audio_frame::AudioFrame,
    audio_source::native::NativeAudioSource,
    audio_stream::native::{NativeAudioStream, NativeAudioStreamOptions},
    audio_track::RtcAudioTrack,
};

use super::{FRAME, Frame, FrameSink, RATE, mixer::FrameSource};

/// Kuyruksuz (`queue_size_ms = 0`) kaynağa yazar; çağrı ilk yoklamada biter.
pub struct RoomSink(pub NativeAudioSource);

impl FrameSink for RoomSink {
    fn push_frame(&mut self, frame: &[i16; FRAME]) {
        let frame = AudioFrame {
            data: Cow::Borrowed(&frame[..]),
            sample_rate: RATE as u32,
            num_channels: 1,
            samples_per_channel: FRAME as u32,
        };
        let future = std::pin::pin!(self.0.capture_frame(&frame));
        let _ = future.poll(&mut Context::from_waker(Waker::noop()));
    }
}

/// Uzak ses parçası; 48 kHz tek kanal.
pub struct TrackSource(NativeAudioStream);

impl TrackSource {
    pub fn new(track: RtcAudioTrack) -> Self {
        let options = NativeAudioStreamOptions {
            queue_size_frames: Some(8),
        };
        Self(NativeAudioStream::with_options(track, RATE, 1, options))
    }
}

impl FrameSource for TrackSource {
    fn poll_frame(&mut self) -> Option<Frame> {
        let mut context = Context::from_waker(Waker::noop());
        loop {
            let Poll::Ready(Some(frame)) = Pin::new(&mut self.0).poll_next(&mut context) else {
                return None;
            };
            if frame.data.len() == FRAME {
                return Some(std::array::from_fn(|i| f32::from(frame.data[i]) / 32_768.0));
            }
        }
    }
}
