//! v13 unified civil-time helpers. Qingzhou ships with Beijing time (UTC+8)
//! as its default and uses this same timezone for tools, reminders, schedules,
//! and the UI. No device timezone or browser timezone is consulted.

pub const DEFAULT_TIMEZONE: &str = "Asia/Shanghai";

fn default_timezone() -> String { DEFAULT_TIMEZONE.to_string() }

/// Canonicalize a configured timezone. Only fixed-offset zones supported by the
/// lightweight core are accepted: Beijing time (UTC+8) and UTC.
pub fn normalize_timezone(input: &str) -> Option<String> {
    let t = input.trim().to_ascii_lowercase();
    match t.as_str() {
        "asia/shanghai" | "asia/chongqing" | "prc" | "utc+8" | "etc/gmt-8" | "beijing" | "北京时间" => Some(DEFAULT_TIMEZONE.to_string()),
        "utc" | "etc/utc" | "gmt" | "z" => Some("UTC".to_string()),
        _ => None,
    }
}

pub fn default_timezone_string() -> String { default_timezone() }

/// Fixed offset in seconds (China has no DST).
pub fn offset_seconds(tz: &str) -> i64 {
    if tz.trim().eq_ignore_ascii_case("UTC") { 0 } else { 8 * 3600 }
}

pub fn offset_minutes(tz: &str) -> i32 { (offset_seconds(tz) / 60) as i32 }

pub fn timezone_label(tz: &str) -> &'static str {
    if tz.trim().eq_ignore_ascii_case("UTC") { "UTC" } else { "北京时间 (UTC+8)" }
}

pub fn timezone_suffix(tz: &str) -> &'static str {
    if tz.trim().eq_ignore_ascii_case("UTC") { "UTC" } else { "北京时间 UTC+8" }
}

/// Howard Hinnant's civil_from_days: days since 1970-01-01 -> (year, month, day).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as i64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Days since 1970-01-01 from a civil date (Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = ((m as i64) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + (d as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parts_in_tz(ms: u64, tz: &str) -> (i64, u32, u32, u32, u32, u32) {
    let shifted = ms as i64 + offset_seconds(tz) * 1000;
    let days = shifted.div_euclid(86_400_000);
    let rem = shifted.rem_euclid(86_400_000);
    let (y, mo, da) = civil_from_days(days);
    let secs = rem / 1000;
    (y, mo, da, (secs / 3600) as u32, ((secs % 3600) / 60) as u32, (secs % 60) as u32)
}

pub fn format_ms_full(ms: u64, tz: &str) -> String {
    let (y, mo, da, h, mi, s) = parts_in_tz(ms, tz);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}（{}）", y, mo, da, h, mi, s, timezone_suffix(tz))
}

pub fn format_secs_full(secs: u64, tz: &str) -> String { format_ms_full(secs.saturating_mul(1000), tz) }

pub fn format_ms_short(ms: u64, tz: &str) -> String {
    let (y, mo, da, h, mi, _) = parts_in_tz(ms, tz);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", y, mo, da, h, mi)
}

pub fn format_now(now_ms: u64, tz: &str) -> String {
    format!("当前时间：{}", format_ms_full(now_ms, tz))
}

fn valid_civil(y: i64, mo: u32, da: u32) -> bool {
    if !(1970..=9999).contains(&y) || mo < 1 || mo > 12 || da < 1 || da > 31 { return false; }
    let back = days_from_civil(y, mo, da);
    let (yy, mm, dd) = civil_from_days(back);
    yy == y && mm == mo && dd == da
}

/// Parse a local-time string in the configured timezone:
/// `YYYY-MM-DD HH:MM`, `YYYY-MM-DD HH:MM:SS`, `YYYY-MM-DDTHH:MM[:SS]`.
/// A pure integer string is treated as an absolute epoch-millisecond timestamp.
/// Returns Unix milliseconds.
pub fn parse_datetime_str(input: &str, tz: &str) -> Result<u64, String> {
    let raw = input.trim();
    let hint = format!("请用 \"YYYY-MM-DD HH:MM\"（{}，例如 \"2026-12-26 08:00\"）或毫秒时间戳", timezone_suffix(tz));
    if raw.is_empty() { return Err(format!("时间不能为空；{}", hint)); }
    if raw.chars().all(|c| c.is_ascii_digit()) {
        let ms = raw.parse::<u64>().map_err(|_| format!("时间无效；{}", hint))?;
        if ms < 1_000_000_000_000 { return Err("epoch 时间必须是毫秒时间戳（13 位）；".to_string() + &hint); }
        return Ok(ms);
    }
    let norm = raw.replace('T', " ");
    let mut parts = norm.split_whitespace();
    let date = parts.next().ok_or_else(|| format!("时间格式无效；{}", hint))?;
    let time = parts.next().ok_or_else(|| format!("时间格式无效；{}", hint))?;
    if parts.next().is_some() { return Err(format!("时间格式无效；{}", hint)); }
    let sep = if date.contains('-') { '-' } else if date.contains('/') { '/' } else { return Err(format!("时间格式无效；{}", hint)); };
    let dp: Vec<&str> = date.split(sep).collect();
    if dp.len() != 3 { return Err(format!("时间格式无效；{}", hint)); }
    let y: i64 = dp[0].parse().map_err(|_| format!("时间格式无效；{}", hint))?;
    let mo: u32 = dp[1].parse().map_err(|_| format!("时间格式无效；{}", hint))?;
    let da: u32 = dp[2].parse().map_err(|_| format!("时间格式无效；{}", hint))?;
    let tp: Vec<&str> = time.split(':').collect();
    if tp.len() < 2 || tp.len() > 3 { return Err(format!("时间格式无效（需要 HH:MM）；{}", hint)); }
    let h: u32 = tp[0].parse().map_err(|_| format!("时间格式无效；{}", hint))?;
    let mi: u32 = tp[1].parse().map_err(|_| format!("时间格式无效；{}", hint))?;
    let s: u32 = if tp.len() == 3 { tp[2].parse().map_err(|_| format!("时间格式无效；{}", hint))? } else { 0 };
    if !valid_civil(y, mo, da) || h > 23 || mi > 59 || s > 59 {
        return Err(format!("日期或时间超出范围；{}", hint));
    }
    let local_secs = days_from_civil(y, mo, da) * 86400 + h as i64 * 3600 + mi as i64 * 60 + s as i64;
    let utc_secs = local_secs - offset_seconds(tz);
    if utc_secs < 0 { return Err("时间不能早于 1970-01-01 00:00（UTC）".into()); }
    Ok((utc_secs as u64).saturating_mul(1000))
}

/// Parse either a JSON number (epoch ms) or a local-time string in `tz`.
pub fn parse_datetime_value(v: &serde_json::Value, tz: &str) -> Result<u64, String> {
    match v {
        serde_json::Value::Number(n) => {
            let ms = n.as_u64().ok_or_else(|| "时间无效：需要非负毫秒时间戳或本地时间字符串".to_string())?;
            if ms < 1_000_000_000_000 { return Err("epoch 时间必须是毫秒时间戳".into()); }
            Ok(ms)
        }
        serde_json::Value::String(s) => parse_datetime_str(s, tz),
        _ => Err("时间无效：需要本地时间字符串或毫秒时间戳".into()),
    }
}

/// Advance a daily occurrence to the next future occurrence preserving local clock
/// time. With fixed-offset zones (Beijing/UTC) adding 86,400,000 ms is exact; we
/// still derive the local day boundaries explicitly so the use of `tz` is clear.
pub fn advance_daily(run_at_ms: u64, now_ms: u64, tz: &str) -> u64 {
    if run_at_ms > now_ms { return run_at_ms; }
    let off = offset_seconds(tz) * 1000;
    let local_run_day = (run_at_ms as i64 + off).div_euclid(86_400_000);
    let local_now_day = (now_ms as i64 + off).div_euclid(86_400_000);
    let days = (local_now_day - local_run_day).max(0) + 1;
    run_at_ms.saturating_add((days as u64).saturating_mul(86_400_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v13_default_timezone_and_normalization() {
        assert_eq!(normalize_timezone("Asia/Shanghai").as_deref(), Some("Asia/Shanghai"));
        assert_eq!(normalize_timezone("UTC").as_deref(), Some("UTC"));
        assert_eq!(normalize_timezone("Mars/Olympus"), None);
        assert_eq!(offset_minutes("Asia/Shanghai"), 480);
        assert_eq!(offset_minutes("UTC"), 0);
        assert_eq!(timezone_label("Asia/Shanghai"), "北京时间 (UTC+8)");
    }

    #[test]
    fn v13_beijing_parse_and_format_cross_midnight() {
        // 2026-12-25 17:30 UTC == 2026-12-26 01:30 Beijing (next civil day).
        let ms = parse_datetime_str("2026-12-26 01:30", "Asia/Shanghai").unwrap();
        assert_eq!(ms, 1_798_219_800_000);
        assert_eq!(format_ms_full(ms, "Asia/Shanghai"), "2026-12-26 01:30:00（北京时间 UTC+8）");
        assert_eq!(format_ms_short(ms, "Asia/Shanghai"), "2026-12-26 01:30");
        assert_eq!(format_ms_full(ms, "UTC"), "2026-12-25 17:30:00（UTC）");
        assert_eq!(parse_datetime_str("2026-12-26T08:00", "Asia/Shanghai").unwrap(), 1_798_243_200_000);
        assert_eq!(parse_datetime_str("1798243200000", "Asia/Shanghai").unwrap(), 1_798_243_200_000);
        assert_eq!(parse_datetime_str("2026-12-26 08:00", "UTC").unwrap(), 1_798_272_000_000);
    }

    #[test]
    fn v13_daily_eight_beijing_is_zero_utc() {
        let run = parse_datetime_str("2026-12-26 08:00", "Asia/Shanghai").unwrap();
        assert_eq!(format_ms_full(run, "UTC"), "2026-12-26 00:00:00（UTC）");
        let next = advance_daily(run, run, "Asia/Shanghai");
        assert_eq!(next - run, 86_400_000);
        assert_eq!(format_ms_short(next, "Asia/Shanghai"), "2026-12-27 08:00");
        assert_eq!(format_ms_full(next, "UTC"), "2026-12-27 00:00:00（UTC）");
        assert_eq!(advance_daily(1_000_000, 1_000_000, "Asia/Shanghai"), 87_400_000);
    }

    #[test]
    fn v13_datetime_validation() {
        assert!(parse_datetime_str("2026-02-30 08:00", "Asia/Shanghai").is_err());
        assert!(parse_datetime_str("2026-12-26 24:00", "Asia/Shanghai").is_err());
        assert!(parse_datetime_str("tomorrow 8am", "Asia/Shanghai").is_err());
        assert!(parse_datetime_str("1798243200", "Asia/Shanghai").is_err()); // seconds, not ms
    }
}
