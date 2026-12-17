use crate::wire::{Fault, Result};
use url::Url;

/// Navigation is deliberately limited to web URLs. Profiles, browser-internal
/// pages, file paths, JavaScript and credentials are never navigation inputs.
pub(crate) fn web_url(input: &str) -> Result<String> {
    const BAD_URL: Fault =
        Fault::Invalid("Use an absolute HTTP(S) URL without embedded credentials.");
    if input.len() > 8192 || input.chars().any(char::is_control) || input.trim() != input {
        return Err(BAD_URL);
    }
    let url = Url::parse(input).map_err(|_| BAD_URL)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(BAD_URL);
    }
    Ok(url.into())
}

pub(crate) fn tab_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 256
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
    {
        return Err(Fault::Invalid(
            "Use a tab id returned by tabs list or tabs open.",
        ));
    }
    Ok(())
}

pub(crate) fn element(reference: &str) -> Result<&str> {
    let id = reference.strip_prefix('@').unwrap_or(reference);
    if !id
        .strip_prefix('e')
        .is_some_and(|v| (1..=9).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(Fault::Invalid("Use a snapshot reference such as e12."));
    }
    Ok(id)
}

pub(crate) fn exact_integer(value: f64) -> Result<u64> {
    // Ardia serializes these integers as 1.0 on Linux. Refuse rounding.
    if !(0.0..=9_007_199_254_740_991.0).contains(&value) || value.fract() != 0.0 {
        Err(Fault::Malformed)
    } else {
        Ok(value as u64)
    }
}
