//! The redirects followed when a release is read or downloaded.

use reqwest::redirect::Policy;

const MAX_REDIRECTS: usize = 5;

/// What to say when `reqwest` reports a redirect error.
pub const REFUSED: &str = "redirected to another protocol, or too many times";

/// Follows a few redirects, and none that leaves the protocol of `url`: such a hop is refused
/// before anything is sent to it.
pub fn same_protocol(url: &str) -> Policy {
    let wanted = url
        .split_once("://")
        .map_or_else(String::new, |(scheme, _)| scheme.to_ascii_lowercase());
    Policy::custom(move |attempt| {
        if attempt.url().scheme() != wanted {
            attempt.error("redirected to another protocol")
        } else if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    })
}
