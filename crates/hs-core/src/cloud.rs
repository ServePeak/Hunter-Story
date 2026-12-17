//! Google Drive cloud-save transfer shared by every shell.
//!
//! The save code is stored as one text file in the player's hidden
//! Drive app-data folder (`appDataFolder`, scope `drive.appdata`): no
//! backend to run, and any Google account works. Request URLs/bodies
//! and response parsing live here so the native shell (hs-app) and the
//! web shell (hs-web) issue byte-identical requests and report
//! identical errors - a platform-specific Drive path is how the
//! Android 403 ("insufficient permissions") happened while web kept
//! printing success over a failed upload.

use serde_json::Value;

pub const DRIVE_SAVE_NAME: &str = "hunterstory_save_code.txt";
pub const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.appdata";
pub const DRIVE_FILES_URL: &str = "https://www.googleapis.com/drive/v3/files";
pub const DRIVE_UPLOAD_BASE: &str = "https://www.googleapis.com/upload/drive/v3/files";

/// Percent-encode for query/form values (unreserved bytes pass through).
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// List query: our fixed file inside appDataFolder, not trashed.
pub fn drive_list_query() -> String {
    format!("'appDataFolder' in parents and name = '{DRIVE_SAVE_NAME}' and trashed=false")
}

/// List URL (metadata only: id + name).
pub fn drive_list_url() -> String {
    format!(
        "{DRIVE_FILES_URL}?spaces=appDataFolder&q={}&fields=files(id,name)",
        url_encode(&drive_list_query())
    )
}

/// Upload URL. `uploadType=media` is content-only: the metadata that
/// places the file in appDataFolder travels as a multipart/related
/// part, so a create must be `uploadType=multipart` - sending
/// multipart bytes to a media URL makes Drive store them as the file
/// body in My Drive root, which the appdata-only scope then rejects
/// with 403 "The user does not have sufficient permissions for this
/// file." Updates (PATCH by id) stay content-only.
pub fn drive_upload_url(file_id: Option<&str>) -> String {
    match file_id {
        Some(id) if !id.trim().is_empty() => {
            format!("{DRIVE_UPLOAD_BASE}/{}?uploadType=media", id.trim())
        }
        _ => format!("{DRIVE_UPLOAD_BASE}?uploadType=multipart"),
    }
}

/// Drive file id of the cloud save in a files.list response.
pub fn drive_find_save_file(list: &Value) -> Option<String> {
    list.get("files")?
        .as_array()?
        .iter()
        .find(|f| f.get("name").and_then(|n| n.as_str()) == Some(DRIVE_SAVE_NAME))
        .and_then(|f| f.get("id").and_then(|i| i.as_str()))
        .map(|s| s.to_string())
}

/// Create (no existing file) upload body: metadata part putting the
/// file in appDataFolder + the save code as the media part.
pub fn drive_create_body(code: &str) -> (String, String) {
    const BOUNDARY: &str = "hs_drive_boundary_42";
    let meta = format!(r#"{{"name":"{DRIVE_SAVE_NAME}","parents":["appDataFolder"]}}"#);
    let body = format!(
        "--{BOUNDARY}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{BOUNDARY}\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n{code}\r\n--{BOUNDARY}--\r\n"
    );
    (body, format!("multipart/related; boundary={BOUNDARY}"))
}

/// Download URL for one file id.
pub fn drive_download_url(id: &str) -> String {
    format!("{DRIVE_FILES_URL}/{}?alt=media", id.trim())
}

/// Short single-line form of a Google API error body for status
/// lines: the `error.message` field, else the trimmed body.
pub fn drive_error_detail(body: &str) -> String {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| body.trim().to_string());
    let one_line: String = msg.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(200).collect()
}

/// User-facing sign-in cancel message (no debug detail).
pub const SIGN_IN_CANCELLED: &str = "User cancelled connection";

/// True when a sign-in error is the user backing out of the picker or
/// consent screen, in any platform's wording: Play services status
/// 12501, `user cancelled ...`, or the desktop loopback's
/// `error=access_denied`. Cancels get one plain message instead of the
/// raw debug text.
pub fn is_sign_in_cancel(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.contains("12501")
        || e.contains("user cancelled")
        || e.contains("user canceled")
        || e.contains("access_denied")
        || e.contains("access denied")
        || e.contains("sign-in cancelled")
        || e.contains("sign-in canceled")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_upload_is_multipart_but_update_is_media() {
        // The create URL must accept the multipart body carrying the
        // appDataFolder metadata; a media URL silently stores the
        // multipart bytes as file content (Android 403 regression).
        assert!(drive_upload_url(None).ends_with("uploadType=multipart"));
        assert!(drive_upload_url(Some("abc")).ends_with("/abc?uploadType=media"));
        assert!(drive_upload_url(Some("  ")).ends_with("uploadType=multipart"));
    }

    #[test]
    fn create_body_carries_metadata_and_code() {
        let (body, ctype) = drive_create_body("HS1;abc");
        assert!(ctype.starts_with("multipart/related; boundary="));
        assert!(body.contains(r#""parents":["appDataFolder"]"#));
        assert!(body.contains("HS1;abc"));
    }

    #[test]
    fn list_url_targets_appdata_name() {
        let u = drive_list_url();
        assert!(u.contains("spaces=appDataFolder"));
        assert!(u.contains("hunterstory_save_code.txt"));
        assert!(u.contains("trashed%3Dfalse"), "q must be encoded: {u}");
    }

    #[test]
    fn find_save_file_matches_by_name() {
        let v: Value = serde_json::from_str(
            r#"{"files":[{"id":"x","name":"other.txt"},{"id":"y","name":"hunterstory_save_code.txt"}]}"#,
        )
        .unwrap();
        assert_eq!(drive_find_save_file(&v).as_deref(), Some("y"));
        let empty: Value = serde_json::from_str(r#"{"files":[]}"#).unwrap();
        assert_eq!(drive_find_save_file(&empty), None);
    }

    #[test]
    fn error_detail_prefers_google_message() {
        let e = r#"{"error":{"code":403,"message":"The user does not have sufficient permissions for this file.","errors":[]}}"#;
        assert_eq!(
            drive_error_detail(e),
            "The user does not have sufficient permissions for this file."
        );
        assert_eq!(drive_error_detail("plain text\n"), "plain text");
        assert_eq!(drive_error_detail(&"x".repeat(500)).len(), 200);
    }

    #[test]
    fn cancel_detected_in_every_platform_wording() {
        // Android helper debug text, Play services status, desktop
        // loopback error, and the shell's own cancel messages.
        for s in [
            "user cancelled Google sign-in (resultCode=0, data=false)",
            "ApiException status=12501 user cancelled Google sign-in",
            "Google sign-in was cancelled (access_denied).",
            "Google sign-in cancelled.",
            "access_denied",
        ] {
            assert!(is_sign_in_cancel(s), "should be cancel: {s}");
        }
        for s in [
            "HTTP 403: The user does not have sufficient permissions for this file.",
            "client_secret is missing.",
            "Google sign-in timed out waiting for the system sign-in screen.",
        ] {
            assert!(!is_sign_in_cancel(s), "not a cancel: {s}");
        }
    }
}
