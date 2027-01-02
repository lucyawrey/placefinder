use std::fmt;
#[cfg(not(target_family = "wasm"))]
use std::time::Duration;

use crate::Text;
use crate::address::{Base, normalize};

#[derive(Debug)]
pub enum FetchError {
    OutsidePlace(String),
    NotFound(String),
    Failed(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            FetchError::OutsidePlace(p) => {
                f.write_str(&Text::file_outside_place.fill(&[("path", p)]))
            }
            FetchError::NotFound(p) => f.write_str(&Text::file_not_found.fill(&[("path", p)])),
            FetchError::Failed(e) => write!(f, "{e}"),
        }
    }
}

impl Base {
    /// Reads a file of the Place. Every Place file goes through here, so caching and HTTPS
    /// belong here too.
    pub fn fetch(&self, path: &str) -> Result<Vec<u8>, FetchError> {
        let segments =
            normalize(path.split('/')).map_err(|_| FetchError::OutsidePlace(path.into()))?;
        let relative = segments.join("/");
        match self {
            Base::Folder(dir) => std::fs::read(dir.join(&relative)).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    FetchError::NotFound(dir.join(&relative).display().to_string())
                }
                _ => FetchError::Failed(e.to_string()),
            }),
            Base::Http(url) => fetch_http(&format!("{url}{relative}")),
        }
    }
}

/// The largest file a Place can serve. ureq's own default is 10 MB, too small for a `.glb`.
#[cfg(not(target_family = "wasm"))]
const MAX_FILE: u64 = 1 << 30;

/// How long a server can go without sending anything.
#[cfg(not(target_family = "wasm"))]
const SILENCE: Duration = Duration::from_secs(30);

#[cfg(not(target_family = "wasm"))]
fn fetch_http(url: &str) -> Result<Vec<u8>, FetchError> {
    let request = (ureq::get(url).config())
        .timeout_connect(Some(SILENCE))
        .timeout_per_read(Some(SILENCE))
        .build();
    match request.call() {
        Ok(mut response) => response
            .body_mut()
            .with_config()
            .limit(MAX_FILE)
            .read_to_vec()
            .map_err(|e| FetchError::Failed(e.to_string())),
        Err(ureq::Error::StatusCode(404)) => Err(FetchError::NotFound(url.into())),
        Err(e) => Err(FetchError::Failed(format!("{url}: {e}"))),
    }
}

#[cfg(target_family = "wasm")]
fn fetch_http(url: &str) -> Result<Vec<u8>, FetchError> {
    Err(FetchError::Failed(format!(
        "{url}: HTTP isn't available on this target yet"
    )))
}
