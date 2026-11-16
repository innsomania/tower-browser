//! Page icons: which announced icon to fetch and the download callback.
//!
//! `DisplayHandler::on_favicon_urlchange` lists the icon URLs of the page.
//! [`pick`] chooses one, the browser host downloads and decodes it
//! (`download_image`, favicon mode, cache allowed) and [`FaviconDownload`]
//! turns the answer into one `EngineEvent::FaviconChanged`. A failed or empty
//! download emits nothing.

use std::sync::Arc;

use cef::{
    CefString, DownloadImageCallback, Image, ImplBinaryValue, ImplDownloadImageCallback, ImplImage,
    WrapDownloadImageCallback, *,
};
use engine_api::{EngineEvent, Favicon, ViewId};

use crate::Inner;

/// Largest icon side asked of CEF in pixels: 32 px drawn on a 2x display.
pub(crate) const MAX_SIZE: u32 = 64;

/// The icon to download from the announced `urls`: the first PNG or ICO, else
/// the first other http(s) image. SVG is skipped (CEF's image download does
/// not decode it). `None` when nothing usable is announced.
pub(crate) fn pick(urls: &[String]) -> Option<&String> {
    let rank = |u: &str| -> Option<u8> {
        let lower = u.to_ascii_lowercase();
        if !(lower.starts_with("https://") || lower.starts_with("http://")) {
            return None;
        }
        let path = lower.split(['?', '#']).next().unwrap_or("");
        if path.ends_with(".svg") {
            None
        } else if path.ends_with(".png") || path.ends_with(".ico") {
            Some(0)
        } else {
            Some(1)
        }
    };
    urls.iter()
        .filter_map(|u| rank(u).map(|r| (r, u)))
        .min_by_key(|(r, _)| *r)
        .map(|(_, u)| u)
}

/// Decodes a CEF image into a [`Favicon`]; `None` when it is empty or odd.
fn decode(image: &mut Image) -> Option<Favicon> {
    if image.is_empty() != 0 {
        return None;
    }
    let (mut w, mut h) = (0, 0);
    let bytes = image.as_bitmap(
        2.0,
        ColorType::RGBA_8888,
        AlphaType::POSTMULTIPLIED,
        Some(&mut w),
        Some(&mut h),
    )?;
    let mut buf = vec![0u8; bytes.size()];
    if buf.is_empty() || bytes.data(Some(&mut buf), 0) != buf.len() {
        return None;
    }
    Favicon::new(u32::try_from(w).ok()?, u32::try_from(h).ok()?, buf)
}

wrap_download_image_callback! {
    pub struct FaviconDownload {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl DownloadImageCallback {
        fn on_download_image_finished(
            &self,
            _image_url: Option<&CefString>,
            http_status_code: ::std::os::raw::c_int,
            image: Option<&mut Image>,
        ) {
            if !(200..300).contains(&http_status_code) {
                return;
            }
            if let Some(favicon) = image.and_then(decode) {
                self.inner.emit(EngineEvent::FaviconChanged {
                    view: self.view,
                    favicon,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::pick;

    fn urls(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn prefers_png_or_ico_and_skips_svg() {
        let l = urls(&[
            "https://a.com/i.svg",
            "https://a.com/i?x=1",
            "https://a.com/f.PNG?v=2",
        ]);
        assert_eq!(
            pick(&l).map(String::as_str),
            Some("https://a.com/f.PNG?v=2")
        );
        let l = urls(&["https://a.com/i.svg", "https://a.com/icon"]);
        assert_eq!(pick(&l).map(String::as_str), Some("https://a.com/icon"));
    }

    #[test]
    fn nothing_usable_gives_none() {
        assert!(pick(&[]).is_none());
        assert!(pick(&urls(&["https://a.com/i.svg", "data:image/png;base64,AA"])).is_none());
    }
}
