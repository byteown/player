use std::{
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Map, Value};

pub fn info(event: &str, fields: Value) {
    emit("info", event, fields);
}

pub fn warn(event: &str, fields: Value) {
    emit("warn", event, fields);
}

pub fn error(event: &str, fields: Value) {
    emit("error", event, fields);
}

pub fn emit(level: &str, event: &str, fields: Value) {
    let line = format_record(level, event, fields);
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
}

pub fn format_record(level: &str, event: &str, fields: Value) -> String {
    let mut map = Map::new();
    map.insert(
        "ts".to_owned(),
        Value::String(format_utc_timestamp(SystemTime::now())),
    );
    map.insert("level".to_owned(), Value::String(level.to_owned()));
    map.insert("event".to_owned(), Value::String(event.to_owned()));
    if let Value::Object(extra) = fields {
        for (key, value) in extra {
            if !matches!(key.as_str(), "ts" | "level" | "event") {
                map.insert(key, value);
            }
        }
    }
    Value::Object(map).to_string()
}

pub fn format_utc_timestamp(now: SystemTime) -> String {
    let secs = now.duration_since(UNIX_EPOCH).map_or(0_i64, |duration| {
        i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
    });
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Converts days since 1970-01-01 into proleptic Gregorian `(year, month, day)`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;

    #[test]
    fn formats_utc_timestamps_and_json_records() {
        assert_eq!(format_utc_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        // 2024-02-29T12:34:56Z -> 19782 days * 86400 + 12*3600 + 34*60 + 56 = 1709210096
        let leap = UNIX_EPOCH + Duration::from_secs(1_709_210_096);
        assert_eq!(format_utc_timestamp(leap), "2024-02-29T12:34:56Z");

        let line = format_record(
            "info",
            "http.request",
            json!({ "status": 204, "method": "GET" }),
        );
        let parsed: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed["level"], "info");
        assert_eq!(parsed["event"], "http.request");
        assert_eq!(parsed["status"], 204);
        assert_eq!(parsed["method"], "GET");
        assert!(parsed["ts"].as_str().unwrap().ends_with('Z'));
    }
}
