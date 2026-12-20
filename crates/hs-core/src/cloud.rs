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
pub const CLOUD_SLOT_COUNT: usize = 3;
pub const DRIVE_SLOT_NAMES: [&str; CLOUD_SLOT_COUNT] = [
    "hunterstory_cloud_slot_1.txt",
    "hunterstory_cloud_slot_2.txt",
    "hunterstory_cloud_slot_3.txt",
];
pub const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.appdata";
pub const DRIVE_FILES_URL: &str = "https://www.googleapis.com/drive/v3/files";
pub const DRIVE_UPLOAD_BASE: &str = "https://www.googleapis.com/upload/drive/v3/files";

/// Drive filename for a cloud slot (`0..CLOUD_SLOT_COUNT`), defaulting to slot 1.
pub fn drive_slot_name(slot: u8) -> &'static str {
    DRIVE_SLOT_NAMES
        .get(slot as usize)
        .copied()
        .unwrap_or(DRIVE_SLOT_NAMES[0])
}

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

/// List query for all non-trashed files inside appDataFolder (all 3 cloud slots + legacy file).
pub fn drive_list_slots_query() -> String {
    "'appDataFolder' in parents and trashed=false".to_string()
}

/// List URL for discovering all 3 cloud slots (and any legacy single-file save).
pub fn drive_list_slots_url() -> String {
    format!(
        "{DRIVE_FILES_URL}?spaces=appDataFolder&q={}&fields=files(id,name)",
        url_encode(&drive_list_slots_query())
    )
}

/// Resolved Google Drive file ids for the 3 independent cloud save slots.
///
/// If Cloud Slot 1 (`hunterstory_cloud_slot_1.txt`) does not exist yet but a
/// legacy `hunterstory_save_code.txt` is present, `read_ids[0]` falls back to
/// the legacy file while `write_ids[0]` stays `None` so uploading to Cloud
/// Slot 1 creates the new slot file without mutating the legacy backup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DriveSlotFiles {
    pub read_ids: [Option<String>; CLOUD_SLOT_COUNT],
    pub write_ids: [Option<String>; CLOUD_SLOT_COUNT],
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

/// Resolve file ids for the 3 cloud slots (plus legacy fallback on Cloud Slot 1 read).
pub fn drive_find_slot_files(list: &Value) -> DriveSlotFiles {
    let mut out = DriveSlotFiles::default();
    let Some(files) = list.get("files").and_then(|f| f.as_array()) else {
        return out;
    };
    let mut legacy_id: Option<String> = None;
    for f in files {
        let Some(name) = f.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        let Some(id) = f.get("id").and_then(|i| i.as_str()) else {
            continue;
        };
        if let Some(idx) = DRIVE_SLOT_NAMES.iter().position(|n| *n == name) {
            out.read_ids[idx] = Some(id.to_string());
            out.write_ids[idx] = Some(id.to_string());
        } else if name == DRIVE_SAVE_NAME {
            legacy_id = Some(id.to_string());
        }
    }
    if out.read_ids[0].is_none() {
        out.read_ids[0] = legacy_id;
    }
    out
}

/// Create (no existing file) upload body for an arbitrary file name inside appDataFolder.
pub fn drive_create_body_named(name: &str, code: &str) -> (String, String) {
    const BOUNDARY: &str = "hs_drive_boundary_42";
    let meta = format!(r#"{{"name":"{name}","parents":["appDataFolder"]}}"#);
    let body = format!(
        "--{BOUNDARY}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{BOUNDARY}\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n{code}\r\n--{BOUNDARY}--\r\n"
    );
    (body, format!("multipart/related; boundary={BOUNDARY}"))
}

/// Create (no existing file) upload body for one of the 3 cloud save slots.
pub fn drive_create_slot_body(slot: u8, code: &str) -> (String, String) {
    drive_create_body_named(drive_slot_name(slot), code)
}

/// Create (no existing file) upload body: metadata part putting the
/// file in appDataFolder + the save code as the media part.
pub fn drive_create_body(code: &str) -> (String, String) {
    drive_create_body_named(DRIVE_SAVE_NAME, code)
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
    fn list_slots_url_and_create_slot_body() {
        let u = drive_list_slots_url();
        assert!(u.contains("spaces=appDataFolder"));
        assert!(u.contains("trashed%3Dfalse"));
        assert!(!u.contains("hunterstory_save_code.txt"));

        let (body, ctype) = drive_create_slot_body(1, "HS1.xyz");
        assert!(ctype.starts_with("multipart/related; boundary="));
        assert!(body.contains(r#""name":"hunterstory_cloud_slot_2.txt""#));
        assert!(body.contains(r#""parents":["appDataFolder"]"#));
        assert!(body.contains("HS1.xyz"));
    }

    #[test]
    fn find_slot_files_handles_legacy_fallback_and_override() {
        // Legacy file only -> read slot 0 falls back, write slot 0 stays None.
        let legacy_only: Value = serde_json::from_str(
            r#"{"files":[{"id":"leg","name":"hunterstory_save_code.txt"},{"id":"s3","name":"hunterstory_cloud_slot_3.txt"}]}"#,
        )
        .unwrap();
        let f1 = drive_find_slot_files(&legacy_only);
        assert_eq!(f1.read_ids[0].as_deref(), Some("leg"));
        assert_eq!(f1.write_ids[0], None);
        assert_eq!(f1.read_ids[1], None);
        assert_eq!(f1.write_ids[1], None);
        assert_eq!(f1.read_ids[2].as_deref(), Some("s3"));
        assert_eq!(f1.write_ids[2].as_deref(), Some("s3"));

        // Explicit slot 1 supersedes legacy file for both read and write.
        let all: Value = serde_json::from_str(
            r#"{"files":[
                {"id":"leg","name":"hunterstory_save_code.txt"},
                {"id":"s1","name":"hunterstory_cloud_slot_1.txt"},
                {"id":"s2","name":"hunterstory_cloud_slot_2.txt"},
                {"id":"s3","name":"hunterstory_cloud_slot_3.txt"}
            ]}"#,
        )
        .unwrap();
        let f2 = drive_find_slot_files(&all);
        assert_eq!(f2.read_ids[0].as_deref(), Some("s1"));
        assert_eq!(f2.write_ids[0].as_deref(), Some("s1"));
        assert_eq!(f2.read_ids[1].as_deref(), Some("s2"));
        assert_eq!(f2.write_ids[1].as_deref(), Some("s2"));
        assert_eq!(f2.read_ids[2].as_deref(), Some("s3"));
        assert_eq!(f2.write_ids[2].as_deref(), Some("s3"));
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
