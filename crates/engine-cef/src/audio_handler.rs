//! Tells the app when a page starts or stops playing sound (the speaker
//! icon on the tab). The sound itself keeps playing; only the start and the
//! end of a stream are used, the PCM packets are ignored.

use std::sync::Arc;

use cef::{AudioHandler, AudioParameters, Browser, *};
use engine_api::{EngineEvent, ViewId};

use crate::Inner;

wrap_audio_handler! {
    pub struct OxiraAudioHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl AudioHandler {
        fn audio_parameters(
            &self,
            _browser: Option<&mut Browser>,
            _params: Option<&mut AudioParameters>,
        ) -> ::std::os::raw::c_int {
            // Proceed with the defaults: the stream must be observed to see
            // its start and stop.
            1
        }

        fn on_audio_stream_started(
            &self,
            _browser: Option<&mut Browser>,
            _params: Option<&AudioParameters>,
            _channels: ::std::os::raw::c_int,
        ) {
            self.inner.emit(EngineEvent::AudioStateChanged {
                view: self.view,
                playing: true,
            });
        }

        fn on_audio_stream_stopped(&self, _browser: Option<&mut Browser>) {
            self.inner.emit(EngineEvent::AudioStateChanged {
                view: self.view,
                playing: false,
            });
        }
    }
}
