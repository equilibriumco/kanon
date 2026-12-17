//! The API key a `RedStone` gateway asks for.
//!
//! `RedStone` retired its open gateways in November 2026: the hosts the
//! relayer's example configuration named stopped resolving, and its SDK now
//! fetches only from *authenticated* gateways, each a URL `RedStone` hands out
//! together with a key, sent as an `x-api-key` header on every request
//! (`FEEDS.md`, *Gateways*). The relayer, `kanon submit`, `kanon dry-run`,
//! `kanon roster` and the module's dry run all fetch, so the key is read and
//! attached here, once.
//!
//! The key is a credential rather than a signing key: it buys a rate limit
//! (one request a second), not authority over anything on chain. It is still a
//! secret, because whoever holds it spends that limit, so it is handled like the
//! signing key: read from a file nobody else can read, never logged, never
//! printed in a `Debug`, and marked sensitive on the request so `reqwest` does
//! not print it either.

use reqwest::header::HeaderValue;

/// The header `RedStone`'s gateways read the key from.
pub const API_KEY_HEADER: &str = "x-api-key";

/// The longest key accepted. `RedStone` does not publish a format; this is a
/// bound on what a file may make us send, not a guess at the format.
const MAX_KEY_LEN: usize = 1024;

/// A gateway API key. Deliberately not `Display`, and `Debug` prints no part of
/// it.
///
/// Held as the header value it is sent as, already checked and marked
/// sensitive, so sending it cannot fail and `reqwest`'s own `Debug` of a
/// request redacts it.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(HeaderValue);

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

impl ApiKey {
    /// The header value, marked sensitive.
    #[must_use]
    pub fn header_value(&self) -> HeaderValue {
        self.0.clone()
    }

    /// A key from its text, as read from a file: surrounding whitespace
    /// dropped, then visible ASCII only. `None` otherwise.
    ///
    /// Visible ASCII because the key goes into an HTTP header, where a control
    /// character could end the header early and a space would be trimmed by
    /// some servers and not others.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let key = text.trim();
        if key.is_empty() || key.len() > MAX_KEY_LEN || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let mut value = HeaderValue::from_str(key).ok()?;
        value.set_sensitive(true);
        Some(Self(value))
    }
}

/// Attaches the key to a request, when there is one.
///
/// A gateway configured without a key gets no header, which is what a local
/// test gateway and any open gateway still running want.
pub fn authorise(
    request: reqwest::RequestBuilder,
    key: Option<&ApiKey>,
) -> reqwest::RequestBuilder {
    match key {
        Some(key) => request.header(API_KEY_HEADER, key.header_value()),
        None => request,
    }
}

/// Why a gateway key could not be read from a file.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ApiKeyFileError {
    #[error("the gateway key file {path:?} cannot be read: {detail}")]
    Unreadable { path: String, detail: String },

    #[error(
        "the gateway key file {0:?} is readable or writable by somebody other than its owner; \
         chmod 600 it, and assume the key has left the machine"
    )]
    Exposed(String),

    #[error(
        "the gateway key file {0:?} does not hold a key: one line of visible ASCII, at most \
         1024 characters"
    )]
    Malformed(String),
}

/// Reads a gateway key from a file, refusing one anybody else can read.
///
/// The same rule as [`crate::key_from_file`], for the same reason: a key file
/// is its owner's alone. A trailing newline is accepted.
///
/// # Errors
///
/// [`ApiKeyFileError`] naming the file and what was wrong with it, never the
/// key.
pub fn api_key_from_file(path: &str) -> Result<ApiKey, ApiKeyFileError> {
    use std::io::Read as _;
    let unreadable = |error: std::io::Error| ApiKeyFileError::Unreadable {
        path: path.to_owned(),
        detail: error.to_string(),
    };
    // Opened once, and the permissions checked on that handle: checking the
    // path and then reading it again would let a rename-based rotation swap a
    // world-readable file in between, and read it past the check. @diogofriggo
    // on #144.
    let mut file = std::fs::File::open(path).map_err(unreadable)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = file.metadata().map_err(unreadable)?;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(ApiKeyFileError::Exposed(path.to_owned()));
        }
    }

    let mut text = String::new();
    file.read_to_string(&mut text).map_err(unreadable)?;
    ApiKey::parse(&text).ok_or_else(|| ApiKeyFileError::Malformed(path.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key `text` names, for comparing with what was read.
    fn key(text: &str) -> ApiKey {
        let mut value = HeaderValue::from_str(text).unwrap();
        value.set_sensitive(true);
        ApiKey(value)
    }

    #[test]
    fn debug_never_shows_the_key() {
        let key = ApiKey::parse("s3cret-key").unwrap();
        assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
        assert!(key.header_value().is_sensitive());
    }

    #[test]
    fn a_key_is_one_line_of_visible_ascii() {
        assert_eq!(ApiKey::parse("abc\n"), Some(key("abc")));
        assert_eq!(ApiKey::parse("  abc  "), Some(key("abc")));
        assert_eq!(ApiKey::parse(""), None);
        assert_eq!(ApiKey::parse("\n"), None);
        assert_eq!(ApiKey::parse("a b"), None);
        assert_eq!(ApiKey::parse("a\nb"), None);
        assert_eq!(ApiKey::parse("a\rb"), None);
        assert_eq!(ApiKey::parse("é"), None);
        assert!(ApiKey::parse(&"k".repeat(MAX_KEY_LEN)).is_some());
        assert_eq!(ApiKey::parse(&"k".repeat(MAX_KEY_LEN + 1)), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_key_file_others_can_read_is_refused_and_the_error_names_no_key() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("kanon-gw-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("redstone.key");
        std::fs::write(&path, "s3cret-key\n").unwrap();
        let path_text = path.to_str().unwrap();

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let refused = api_key_from_file(path_text).unwrap_err();
        assert_eq!(refused, ApiKeyFileError::Exposed(path_text.to_owned()));
        assert!(!refused.to_string().contains("s3cret"));

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(api_key_from_file(path_text), Ok(key("s3cret-key")));

        std::fs::write(&path, "two words\n").unwrap();
        let malformed = api_key_from_file(path_text).unwrap_err();
        assert_eq!(malformed, ApiKeyFileError::Malformed(path_text.to_owned()));
        assert!(!malformed.to_string().contains("two"));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
