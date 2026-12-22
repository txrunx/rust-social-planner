//! Form parts and checks for what people type, shared by the apps.

use crate::error::{AppError, Result};

/// Trims a text and refuses one that is too long.
pub fn text(value: &str, label: &str, max: usize) -> Result<String> {
    // Browsers send line breaks as \r\n.
    let value = value.replace("\r\n", "\n").trim().to_owned();
    if value.chars().count() > max {
        return Err(AppError::invalid(format!("{label} must be at most {max} characters")));
    }
    Ok(value)
}

/// Like `text`, but it can't be empty.
pub fn required(value: &str, label: &str, max: usize) -> Result<String> {
    let value = text(value, label, max)?;
    if value.is_empty() { Err(AppError::invalid(format!("{label} can't be empty"))) } else { Ok(value) }
}

pub fn check_url(url: &str) -> Result<()> {
    let ok = url.len() <= 2000 && url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
    if ok { Ok(()) } else { Err(AppError::invalid("Enter a full address starting with http:// or https://")) }
}
