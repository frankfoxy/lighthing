use std::time::{SystemTime, UNIX_EPOCH};

use crate::query::SearchOptions;

#[cfg(windows)]
use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};

/// Returns the current OS local UTC offset in seconds (e.g. `+28800` for UTC+8).
pub fn local_utc_offset_sec() -> i32 {
    #[cfg(windows)]
    unsafe {
        let mut tzi: TIME_ZONE_INFORMATION = std::mem::zeroed();
        let state = GetTimeZoneInformation(&mut tzi);
        // TIME_ZONE_ID_STANDARD = 1, TIME_ZONE_ID_DAYLIGHT = 2
        let sub_bias = match state {
            1 => tzi.StandardBias,
            2 => tzi.DaylightBias,
            _ => 0,
        };
        let total_bias_min = tzi.Bias.saturating_add(sub_bias);
        total_bias_min.saturating_mul(-60)
    }
    #[cfg(not(windows))]
    {
        0
    }
}

#[inline]
pub fn now_unix_sec() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32)
}

#[derive(Clone, Copy, Debug)]
pub struct DateContext {
    pub now_sec: u32,
    pub tz_offset_sec: i32,
    pub local_days: i64,
    pub year: i64,
    pub month: i64,
    pub day: i64,
    /// Monday = 0, Tuesday = 1, ..., Sunday = 6
    pub weekday_mon0: i64,
}

impl DateContext {
    pub fn from_opts(opts: &SearchOptions) -> Self {
        let now_sec = opts.now_unix_sec.unwrap_or_else(now_unix_sec);
        let tz_offset_sec = opts.tz_offset_sec.unwrap_or_else(local_utc_offset_sec);
        let local_sec = now_sec as i64 + tz_offset_sec as i64;
        let local_days = local_sec.div_euclid(86_400);
        let (year, month, day) = civil_from_days(local_days);
        // 1970-01-01 was Thursday (Mon=0 -> 3)
        let weekday_mon0 = (local_days + 3).rem_euclid(7);
        Self {
            now_sec,
            tz_offset_sec,
            local_days,
            year,
            month,
            day,
            weekday_mon0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateMatch {
    pub min_sec: Option<u32>,
    pub max_sec: Option<u32>,
    pub display: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateTokenSpan {
    pub byte_start: usize,
    pub byte_end: usize,
    pub negated: bool,
    pub min_sec: Option<u32>,
    pub max_sec: Option<u32>,
    pub label: String,
}

#[inline]
const fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

#[inline]
const fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-from-days algorithm: days since 1970-01-01 -> (Y, M, D).
#[inline]
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let yr = y + if m <= 2 { 1 } else { 0 };
    (yr, m, d)
}

/// Howard Hinnant's days-from-civil algorithm: valid (Y, M, D) -> days since 1970-01-01.
#[inline]
pub fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1970..=2100).contains(&y) || !(1..=12).contains(&m) {
        return None;
    }
    let dim = days_in_month(y, m);
    if d < 1 || d > dim {
        return None;
    }
    let y2 = y - if m <= 2 { 1 } else { 0 };
    let era = y2.div_euclid(400);
    let yoe = y2.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

#[inline]
fn clamp_i64_to_u32(v: i64) -> u32 {
    v.clamp(0, u32::MAX as i64) as u32
}

#[inline]
fn local_day_start_utc(days: i64, tz_offset_sec: i32) -> u32 {
    clamp_i64_to_u32(days * 86_400 - tz_offset_sec as i64)
}

#[inline]
fn local_day_bounds_utc(days: i64, tz_offset_sec: i32) -> (u32, u32) {
    let start = local_day_start_utc(days, tz_offset_sec);
    let end = clamp_i64_to_u32((days + 1) * 86_400 - 1 - tz_offset_sec as i64);
    (start, end)
}

#[inline]
fn local_day_span_bounds_utc(start_days: i64, end_days: i64, tz_offset_sec: i32) -> (u32, u32) {
    let lo = local_day_start_utc(start_days, tz_offset_sec);
    let hi = clamp_i64_to_u32((end_days + 1) * 86_400 - 1 - tz_offset_sec as i64);
    (lo, hi)
}

fn month_bounds_utc(y: i64, m: i64, tz_offset_sec: i32) -> Option<(u32, u32)> {
    let d0 = days_from_civil(y, m, 1)?;
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let d1 = days_from_civil(ny, nm, 1)? - 1;
    Some(local_day_span_bounds_utc(d0, d1, tz_offset_sec))
}

fn year_bounds_utc(y: i64, tz_offset_sec: i32) -> Option<(u32, u32)> {
    let d0 = days_from_civil(y, 1, 1)?;
    let d1 = days_from_civil(y, 12, 31)?;
    Some(local_day_span_bounds_utc(d0, d1, tz_offset_sec))
}

fn prev_month_ym(y: i64, m: i64, back: i64) -> (i64, i64) {
    let total = y * 12 + (m - 1) - back;
    (total.div_euclid(12), total.rem_euclid(12) + 1)
}

fn infer_day_for_md(m: i64, d: i64, ctx: &DateContext) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    if let Some(days) = days_from_civil(ctx.year, m, d) {
        if days <= ctx.local_days {
            return Some(days);
        }
        return days_from_civil(ctx.year - 1, m, d);
    }
    // e.g. Feb 29 queried during a non-leap year
    days_from_civil(ctx.year - 1, m, d)
}

fn infer_year_for_month(m: i64, ctx: &DateContext) -> Option<i64> {
    if !(1..=12).contains(&m) {
        return None;
    }
    Some(if m <= ctx.month { ctx.year } else { ctx.year - 1 })
}

/// Strips a recognized date-filter field modifier prefix (`dm:`, `date:`, `日期:`, etc.).
pub fn strip_date_field_prefix(w: &str) -> Option<&str> {
    let colon_byte = w.find([':', '：'])?;
    let key = &w[..colon_byte];
    let sep_len = if w[colon_byte..].starts_with('：') {
        '：'.len_utf8()
    } else {
        1
    };
    let rest = &w[colon_byte + sep_len..];
    if key.eq_ignore_ascii_case("dm")
        || key.eq_ignore_ascii_case("date")
        || key.eq_ignore_ascii_case("datemodified")
        || key.eq_ignore_ascii_case("modified")
        || key.eq_ignore_ascii_case("mtime")
        || key.eq_ignore_ascii_case("time")
        || key == "日期"
        || key == "时间"
        || key == "修改日期"
        || key == "修改时间"
    {
        Some(rest)
    } else {
        None
    }
}

pub fn format_local_ymd(utc_sec: u32, tz_offset_sec: i32) -> (i64, i64, i64) {
    let local = utc_sec as i64 + tz_offset_sec as i64;
    civil_from_days(local.div_euclid(86_400))
}

fn format_compact_date(utc_sec: u32, ctx: &DateContext) -> String {
    let (y, m, d) = format_local_ymd(utc_sec, ctx.tz_offset_sec);
    if y == ctx.year {
        format!("{m:02}-{d:02}")
    } else {
        format!("{y:04}-{m:02}-{d:02}")
    }
}

pub fn format_date_range_badge(
    min_sec: Option<u32>,
    max_sec: Option<u32>,
    ctx: &DateContext,
) -> String {
    match (min_sec, max_sec) {
        (Some(lo), Some(hi)) if lo > hi => String::from("none"),
        (Some(lo), Some(hi)) => {
            let d_lo = format_local_ymd(lo, ctx.tz_offset_sec);
            let d_hi = format_local_ymd(hi, ctx.tz_offset_sec);
            if d_lo == d_hi {
                format_compact_date(lo, ctx)
            } else {
                format!(
                    "{}..{}",
                    format_compact_date(lo, ctx),
                    format_compact_date(hi, ctx)
                )
            }
        }
        (Some(lo), None) => format!(">={}", format_compact_date(lo, ctx)),
        (None, Some(hi)) => format!("<={}", format_compact_date(hi, ctx)),
        (None, None) => String::from("*"),
    }
}

fn parse_pos_int_or_cn(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        let v: u32 = s.parse().ok()?;
        return (1..=99_999).contains(&v).then_some(v);
    }
    match s {
        "一" => Some(1),
        "二" | "两" => Some(2),
        "三" => Some(3),
        "四" => Some(4),
        "五" => Some(5),
        "六" => Some(6),
        "七" => Some(7),
        "八" => Some(8),
        "九" => Some(9),
        "十" => Some(10),
        "十一" => Some(11),
        "十二" => Some(12),
        "十五" => Some(15),
        "二十" => Some(20),
        "三十" => Some(30),
        _ => None,
    }
}

fn rolling_sec_bounds(seconds: u64, ctx: &DateContext) -> (u32, u32) {
    let min_sec = (ctx.now_sec as u64).saturating_sub(seconds) as u32;
    (min_sec, ctx.now_sec)
}

fn rolling_day_bounds(days: u32, ctx: &DateContext) -> (u32, u32) {
    if days <= 1 {
        return local_day_bounds_utc(ctx.local_days, ctx.tz_offset_sec);
    }
    let start_day = ctx.local_days - (days as i64 - 1);
    (
        local_day_start_utc(start_day, ctx.tz_offset_sec),
        ctx.now_sec,
    )
}

fn parse_relative_keyword(wl: &str, raw: &str, ctx: &DateContext, prefixed: bool) -> Option<(u32, u32)> {
    let today_start = ctx.local_days;
    // English keywords
    match wl {
        "today" => return Some(local_day_bounds_utc(today_start, ctx.tz_offset_sec)),
        "yesterday" => return Some(local_day_bounds_utc(today_start - 1, ctx.tz_offset_sec)),
        "daybeforeyesterday" | "ereyesterday" => {
            return Some(local_day_bounds_utc(today_start - 2, ctx.tz_offset_sec))
        }
        "thisweek" => {
            let mon = today_start - ctx.weekday_mon0;
            return Some(local_day_span_bounds_utc(mon, mon + 6, ctx.tz_offset_sec));
        }
        "lastweek" => {
            let mon = today_start - ctx.weekday_mon0 - 7;
            return Some(local_day_span_bounds_utc(mon, mon + 6, ctx.tz_offset_sec));
        }
        "pastweek" => return Some(rolling_day_bounds(7, ctx)),
        "thismonth" => return month_bounds_utc(ctx.year, ctx.month, ctx.tz_offset_sec),
        "lastmonth" => {
            let (py, pm) = prev_month_ym(ctx.year, ctx.month, 1);
            return month_bounds_utc(py, pm, ctx.tz_offset_sec);
        }
        "pastmonth" => return Some(rolling_day_bounds(30, ctx)),
        "thisyear" => return year_bounds_utc(ctx.year, ctx.tz_offset_sec),
        "lastyear" => return year_bounds_utc(ctx.year - 1, ctx.tz_offset_sec),
        "pastyear" => return Some(rolling_day_bounds(365, ctx)),
        // Pinyin day/week/month/year keywords
        "jintian" | "jinri" | "dangtian" => {
            return Some(local_day_bounds_utc(today_start, ctx.tz_offset_sec))
        }
        "zuotian" | "zuori" => {
            return Some(local_day_bounds_utc(today_start - 1, ctx.tz_offset_sec))
        }
        "qiantian" => return Some(local_day_bounds_utc(today_start - 2, ctx.tz_offset_sec)),
        "daqiantian" => return Some(local_day_bounds_utc(today_start - 3, ctx.tz_offset_sec)),
        "benzhou" | "zhezhou" | "benxingqi" | "zhexingqi" => {
            let mon = today_start - ctx.weekday_mon0;
            return Some(local_day_span_bounds_utc(mon, mon + 6, ctx.tz_offset_sec));
        }
        "shangzhou" | "shangxingqi" => {
            let mon = today_start - ctx.weekday_mon0 - 7;
            return Some(local_day_span_bounds_utc(mon, mon + 6, ctx.tz_offset_sec));
        }
        "shangshangzhou" => {
            let mon = today_start - ctx.weekday_mon0 - 14;
            return Some(local_day_span_bounds_utc(mon, mon + 6, ctx.tz_offset_sec));
        }
        "benyue" | "zheyue" | "zhegeyue" | "dangyue" => {
            return month_bounds_utc(ctx.year, ctx.month, ctx.tz_offset_sec)
        }
        "shangyue" | "shanggeyue" => {
            let (py, pm) = prev_month_ym(ctx.year, ctx.month, 1);
            return month_bounds_utc(py, pm, ctx.tz_offset_sec);
        }
        "shangshangyue" | "shangshanggeyue" => {
            let (py, pm) = prev_month_ym(ctx.year, ctx.month, 2);
            return month_bounds_utc(py, pm, ctx.tz_offset_sec);
        }
        "jinnian" | "bennian" | "dangnian" => {
            return year_bounds_utc(ctx.year, ctx.tz_offset_sec)
        }
        "qunian" => return year_bounds_utc(ctx.year - 1, ctx.tz_offset_sec),
        "qiannian" => return year_bounds_utc(ctx.year - 2, ctx.tz_offset_sec),
        "zuijin" | "jinqi" => return Some(rolling_day_bounds(7, ctx)),
        _ => {}
    }

    // Chinese exact keywords
    match raw {
        "今天" | "今日" | "当天" => {
            return Some(local_day_bounds_utc(today_start, ctx.tz_offset_sec))
        }
        "昨天" | "昨日" => return Some(local_day_bounds_utc(today_start - 1, ctx.tz_offset_sec)),
        "前天" | "前日" => return Some(local_day_bounds_utc(today_start - 2, ctx.tz_offset_sec)),
        "大前天" => return Some(local_day_bounds_utc(today_start - 3, ctx.tz_offset_sec)),
        "本周" | "这周" | "本星期" | "这星期" | "本礼拜" | "这礼拜" => {
            let mon = today_start - ctx.weekday_mon0;
            return Some(local_day_span_bounds_utc(mon, mon + 6, ctx.tz_offset_sec));
        }
        "上周" | "上星期" | "上礼拜" => {
            let mon = today_start - ctx.weekday_mon0 - 7;
            return Some(local_day_span_bounds_utc(mon, mon + 6, ctx.tz_offset_sec));
        }
        "上上周" | "上上星期" => {
            let mon = today_start - ctx.weekday_mon0 - 14;
            return Some(local_day_span_bounds_utc(mon, mon + 6, ctx.tz_offset_sec));
        }
        "本月" | "这个月" | "当月" => return month_bounds_utc(ctx.year, ctx.month, ctx.tz_offset_sec),
        "上月" | "上个月" => {
            let (py, pm) = prev_month_ym(ctx.year, ctx.month, 1);
            return month_bounds_utc(py, pm, ctx.tz_offset_sec);
        }
        "上上月" | "上上个月" => {
            let (py, pm) = prev_month_ym(ctx.year, ctx.month, 2);
            return month_bounds_utc(py, pm, ctx.tz_offset_sec);
        }
        "今年" | "本年" | "当年" => return year_bounds_utc(ctx.year, ctx.tz_offset_sec),
        "去年" => return year_bounds_utc(ctx.year - 1, ctx.tz_offset_sec),
        "前年" => return year_bounds_utc(ctx.year - 2, ctx.tz_offset_sec),
        "大前年" => return year_bounds_utc(ctx.year - 3, ctx.tz_offset_sec),
        "最近" | "近期" => return Some(rolling_day_bounds(7, ctx)),
        "半个月" | "半月" | "半个月内" | "近半个月" | "最近半个月" => {
            return Some(rolling_day_bounds(15, ctx))
        }
        "半年" | "半年内" | "近半年" | "最近半年" => return Some(rolling_day_bounds(183, ctx)),
        _ => {}
    }

    // Parameterized English forms: lastNh / pastNd / Ndaysago (+ prefixed shorthands 7d/24h/2w/1m/1y)
    if let Some(num_unit) = wl.strip_prefix("last").or_else(|| wl.strip_prefix("past")) {
        if let Some(b) = parse_en_duration(num_unit, ctx) {
            return Some(b);
        }
    }
    if let Some(body) = wl.strip_suffix("ago") {
        for suf in ["days", "day", "d"] {
            if let Some(n_str) = body.strip_suffix(suf) {
                if let Some(n) = parse_pos_int_or_cn(n_str) {
                    return Some(local_day_bounds_utc(today_start - n as i64, ctx.tz_offset_sec));
                }
            }
        }
        for suf in ["hours", "hour", "hrs", "hr", "h"] {
            if let Some(n_str) = body.strip_suffix(suf) {
                if let Some(n) = parse_pos_int_or_cn(n_str) {
                    return Some(rolling_sec_bounds(n as u64 * 3600, ctx));
                }
            }
        }
    }
    if prefixed {
        if let Some(b) = parse_en_duration(wl, ctx) {
            return Some(b);
        }
    }

    // Parameterized Chinese forms: 近3天, 最近7天, 过去3天, 3天内, 3天以内, 3天前, etc.
    for prefix in ["最近", "过去", "近"] {
        if let Some(body) = raw.strip_prefix(prefix) {
            let body = body.strip_suffix("以内").or_else(|| body.strip_suffix('内')).unwrap_or(body);
            if let Some(b) = parse_cn_rolling_body(body, ctx) {
                return Some(b);
            }
        }
    }
    if let Some(body) = raw.strip_suffix("以内").or_else(|| raw.strip_suffix('内')) {
        if let Some(b) = parse_cn_rolling_body(body, ctx) {
            return Some(b);
        }
    }
    if let Some(body) = raw.strip_suffix('前') {
        for suf in ["天", "日"] {
            if let Some(n_str) = body.strip_suffix(suf) {
                if let Some(n) = parse_pos_int_or_cn(n_str) {
                    return Some(local_day_bounds_utc(today_start - n as i64, ctx.tz_offset_sec));
                }
            }
        }
    }

    // Parameterized Pinyin forms: jin3tian / zuijin7tian / 3tiannei / 3tianqian / jin24xiaoshi
    for prefix in ["zuijin", "guoqu", "jin"] {
        if let Some(body) = wl.strip_prefix(prefix) {
            let body = body
                .strip_suffix("yinei")
                .or_else(|| body.strip_suffix("nei"))
                .unwrap_or(body);
            if let Some(b) = parse_pinyin_rolling_body(body, ctx) {
                return Some(b);
            }
        }
    }
    if let Some(body) = wl.strip_suffix("yinei").or_else(|| wl.strip_suffix("nei")) {
        if let Some(b) = parse_pinyin_rolling_body(body, ctx) {
            return Some(b);
        }
    }
    if let Some(body) = wl.strip_suffix("qian") {
        if let Some(n_str) = body.strip_suffix("tian").or_else(|| body.strip_suffix("ri")) {
            if n_str.bytes().all(|b| b.is_ascii_digit()) {
                if let Some(n) = parse_pos_int_or_cn(n_str) {
                    return Some(local_day_bounds_utc(today_start - n as i64, ctx.tz_offset_sec));
                }
            }
        }
    }

    None
}

fn parse_en_duration(s: &str, ctx: &DateContext) -> Option<(u32, u32)> {
    for (suf, unit) in [
        ("hours", 'h'),
        ("hour", 'h'),
        ("hrs", 'h'),
        ("hr", 'h'),
        ("h", 'h'),
        ("days", 'd'),
        ("day", 'd'),
        ("d", 'd'),
        ("weeks", 'w'),
        ("week", 'w'),
        ("wks", 'w'),
        ("wk", 'w'),
        ("w", 'w'),
        ("months", 'm'),
        ("month", 'm'),
        ("mos", 'm'),
        ("mo", 'm'),
        ("m", 'm'),
        ("years", 'y'),
        ("year", 'y'),
        ("yrs", 'y'),
        ("yr", 'y'),
        ("y", 'y'),
    ] {
        if let Some(n_str) = s.strip_suffix(suf) {
            if let Some(n) = parse_pos_int_or_cn(n_str) {
                return Some(match unit {
                    'h' => rolling_sec_bounds(n as u64 * 3600, ctx),
                    'd' => rolling_day_bounds(n, ctx),
                    'w' => rolling_day_bounds(n.saturating_mul(7), ctx),
                    'm' => rolling_day_bounds(n.saturating_mul(30), ctx),
                    'y' => rolling_day_bounds(n.saturating_mul(365), ctx),
                    _ => return None,
                });
            }
        }
    }
    None
}

fn parse_cn_rolling_body(body: &str, ctx: &DateContext) -> Option<(u32, u32)> {
    for (suf, mult_days) in [
        ("天", 1u32),
        ("日", 1),
        ("周", 7),
        ("星期", 7),
        ("礼拜", 7),
        ("个月", 30),
        ("月", 30),
        ("年", 365),
    ] {
        if let Some(n_str) = body.strip_suffix(suf) {
            if let Some(n) = parse_pos_int_or_cn(n_str) {
                return Some(rolling_day_bounds(n.saturating_mul(mult_days), ctx));
            }
        }
    }
    for suf in ["小时", "时"] {
        if let Some(n_str) = body.strip_suffix(suf) {
            if let Some(n) = parse_pos_int_or_cn(n_str) {
                return Some(rolling_sec_bounds(n as u64 * 3600, ctx));
            }
        }
    }
    None
}

fn parse_pinyin_rolling_body(body: &str, ctx: &DateContext) -> Option<(u32, u32)> {
    for (suf, kind) in [
        ("xiaoshi", 'h'),
        ("tian", 'd'),
        ("ri", 'd'),
        ("zhou", 'w'),
        ("xingqi", 'w'),
        ("geyue", 'm'),
        ("yue", 'm'),
        ("nian", 'y'),
    ] {
        if let Some(n_str) = body.strip_suffix(suf) {
            if !n_str.is_empty() && n_str.bytes().all(|b| b.is_ascii_digit()) {
                if let Some(n) = parse_pos_int_or_cn(n_str) {
                    return Some(match kind {
                        'h' => rolling_sec_bounds(n as u64 * 3600, ctx),
                        'd' => rolling_day_bounds(n, ctx),
                        'w' => rolling_day_bounds(n.saturating_mul(7), ctx),
                        'm' => rolling_day_bounds(n.saturating_mul(30), ctx),
                        'y' => rolling_day_bounds(n.saturating_mul(365), ctx),
                        _ => return None,
                    });
                }
            }
        }
    }
    None
}

fn parse_en_month(s: &str) -> Option<i64> {
    match s {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

#[inline]
fn is_1_to_4_year(s: &str) -> Option<i64> {
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) {
        let y: i64 = s.parse().ok()?;
        (1970..=2100).contains(&y).then_some(y)
    } else {
        None
    }
}

#[inline]
fn parse_1_or_2_digits(s: &str) -> Option<i64> {
    if (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    }
}

fn parse_calendar_date(raw: &str, wl: &str, ctx: &DateContext, prefixed: bool) -> Option<(u32, u32)> {
    // 1. Numeric separated: YYYY-MM-DD / YYYY/M/D / YYYY.M.D / YYYY-MM / YYYY/M / M/D (+ prefixed M-D / YYYY)
    if let Some(sep) = if raw.contains('/') {
        Some('/')
    } else if raw.contains('-') {
        Some('-')
    } else if raw.contains('.') {
        Some('.')
    } else {
        None
    } {
        let parts: Vec<&str> = raw.split(sep).collect();
        match parts.len() {
            3 => {
                let y = is_1_to_4_year(parts[0])?;
                let m = parse_1_or_2_digits(parts[1])?;
                let d = parse_1_or_2_digits(parts[2])?;
                let days = days_from_civil(y, m, d)?;
                return Some(local_day_bounds_utc(days, ctx.tz_offset_sec));
            }
            2 => {
                if let Some(y) = is_1_to_4_year(parts[0]) {
                    if let Some(m) = parse_1_or_2_digits(parts[1]) {
                        if sep != '.' {
                            return month_bounds_utc(y, m, ctx.tz_offset_sec);
                        }
                    }
                    if prefixed {
                        if let Some(m) = parse_en_month(&parts[1].to_ascii_lowercase()) {
                            return month_bounds_utc(y, m, ctx.tz_offset_sec);
                        }
                    }
                } else if sep == '/' || (prefixed && sep == '-') {
                    let m = parse_1_or_2_digits(parts[0])?;
                    let d = parse_1_or_2_digits(parts[1])?;
                    let days = infer_day_for_md(m, d, ctx)?;
                    return Some(local_day_bounds_utc(days, ctx.tz_offset_sec));
                } else if prefixed && sep == '-' {
                    if let (Some(m), Some(y)) = (
                        parse_en_month(&parts[0].to_ascii_lowercase()),
                        is_1_to_4_year(parts[1]),
                    ) {
                        return month_bounds_utc(y, m, ctx.tz_offset_sec);
                    }
                }
            }
            _ => {}
        }
    }

    if prefixed {
        if let Some(y) = is_1_to_4_year(raw) {
            return year_bounds_utc(y, ctx.tz_offset_sec);
        }
        if let Some(m) = parse_en_month(wl) {
            let y = infer_year_for_month(m, ctx)?;
            return month_bounds_utc(y, m, ctx.tz_offset_sec);
        }
        // e.g. dm:oct25
        let split_digit = wl.find(|c: char| c.is_ascii_digit());
        if let Some(idx) = split_digit {
            if let (Some(m), Some(d)) = (
                parse_en_month(&wl[..idx]),
                parse_1_or_2_digits(&wl[idx..]),
            ) {
                let days = infer_day_for_md(m, d, ctx)?;
                return Some(local_day_bounds_utc(days, ctx.tz_offset_sec));
            }
        }
    }

    // 2. Chinese calendar expressions:
    // YYYY年M月D日 / YYYY年M月D号 / YYYY年M月D / YYYY年M月 / YYYY年 / M月D日 / M月D号 / M月D / M月
    parse_chinese_calendar(raw, ctx)
}

fn parse_chinese_calendar(raw: &str, ctx: &DateContext) -> Option<(u32, u32)> {
    if !raw.contains('年') && !raw.contains('月') {
        return None;
    }
    let mut s = raw;
    let explicit_year = if let Some((y_str, rest)) = s.split_once('年') {
        let y = is_1_to_4_year(y_str)?;
        s = rest;
        if s.is_empty() {
            return year_bounds_utc(y, ctx.tz_offset_sec);
        }
        Some(y)
    } else {
        None
    };

    let (m_str, rest) = s.split_once('月')?;
    let m = parse_1_or_2_digits(m_str)?;
    if !(1..=12).contains(&m) {
        return None;
    }
    if rest.is_empty() {
        let y = explicit_year.or_else(|| infer_year_for_month(m, ctx))?;
        return month_bounds_utc(y, m, ctx.tz_offset_sec);
    }
    let d_str = rest
        .strip_suffix('日')
        .or_else(|| rest.strip_suffix('号'))
        .unwrap_or(rest);
    let d = parse_1_or_2_digits(d_str)?;
    let days = if let Some(y) = explicit_year {
        days_from_civil(y, m, d)?
    } else {
        infer_day_for_md(m, d, ctx)?
    };
    Some(local_day_bounds_utc(days, ctx.tz_offset_sec))
}

fn parse_single_atom(tok: &str, ctx: &DateContext, prefixed: bool) -> Option<(u32, u32)> {
    if tok.is_empty() {
        return None;
    }
    let wl = tok.to_ascii_lowercase();
    if let Some(b) = parse_relative_keyword(&wl, tok, ctx, prefixed) {
        return Some(b);
    }
    parse_calendar_date(tok, &wl, ctx, prefixed)
}

fn find_range_split(s: &str, prefixed: bool) -> Option<(&str, &str)> {
    for sep in ["..", "~", "至", "到"] {
        if let Some(pos) = s.find(sep) {
            return Some((&s[..pos], &s[pos + sep.len()..]));
        }
    }
    // For hyphen range A-B:
    // - avoid breaking YYYY-MM-DD / YYYY-MM (already handled by single atom check first)
    // - only allow bare hyphen range if at least one side has `/` or `月` or `年` (or both have 1 slash/month),
    //   e.g. `10/20-10/25`, `10月1日-10月25日`, `yesterday-today`.
    if let Some(pos) = s.find('-') {
        let a = &s[..pos];
        let b = &s[pos + 1..];
        if !a.is_empty() && !b.is_empty() {
            let has_date_marker = a.contains('/')
                || a.contains('月')
                || a.contains('年')
                || b.contains('/')
                || b.contains('月')
                || b.contains('年');
            if prefixed || has_date_marker {
                return Some((a, b));
            }
        }
    }
    None
}

fn parse_expr_with_mode(tok: &str, ctx: &DateContext, prefixed: bool) -> Option<DateMatch> {
    let tok = tok.trim();
    if tok.is_empty() {
        return None;
    }
    if let Some(v) = tok.strip_prefix(">=") {
        let (a, _) = parse_single_atom(v, ctx, prefixed)?;
        let disp = format_date_range_badge(Some(a), None, ctx);
        return Some(DateMatch {
            min_sec: Some(a),
            max_sec: None,
            display: disp,
        });
    }
    if let Some(v) = tok.strip_prefix("<=") {
        let (_, b) = parse_single_atom(v, ctx, prefixed)?;
        let disp = format_date_range_badge(None, Some(b), ctx);
        return Some(DateMatch {
            min_sec: None,
            max_sec: Some(b),
            display: disp,
        });
    }
    if let Some(v) = tok.strip_prefix('>') {
        let (_, b) = parse_single_atom(v, ctx, prefixed)?;
        let lo = b.saturating_add(1);
        let disp = format_date_range_badge(Some(lo), None, ctx);
        return Some(DateMatch {
            min_sec: Some(lo),
            max_sec: None,
            display: disp,
        });
    }
    if let Some(v) = tok.strip_prefix('<') {
        let (a, _) = parse_single_atom(v, ctx, prefixed)?;
        let (min_sec, max_sec) = if a > 0 {
            (None, Some(a - 1))
        } else {
            (Some(1), Some(0))
        };
        let disp = format_date_range_badge(min_sec, max_sec, ctx);
        return Some(DateMatch {
            min_sec,
            max_sec,
            display: disp,
        });
    }

    // Try single atom BEFORE hyphen-range split so `2026-10-25` and `dm:10-25` stay single dates.
    if let Some((a, b)) = parse_single_atom(tok, ctx, prefixed) {
        let disp = format_date_range_badge(Some(a), Some(b), ctx);
        return Some(DateMatch {
            min_sec: Some(a),
            max_sec: Some(b),
            display: disp,
        });
    }

    if let Some((lhs, rhs)) = find_range_split(tok, prefixed) {
        if lhs.is_empty() && rhs.is_empty() {
            return None;
        }
        let min_sec = if lhs.is_empty() {
            None
        } else {
            Some(parse_single_atom(lhs, ctx, prefixed)?.0)
        };
        let max_sec = if rhs.is_empty() {
            None
        } else {
            Some(parse_single_atom(rhs, ctx, prefixed)?.1)
        };
        let disp = format_date_range_badge(min_sec, max_sec, ctx);
        return Some(DateMatch {
            min_sec,
            max_sec,
            display: disp,
        });
    }

    None
}

/// Parses a bare (unprefixed) token as a date/time filter range, if valid.
pub fn parse_bare_date_expr(tok: &str, ctx: &DateContext) -> Option<DateMatch> {
    parse_expr_with_mode(tok, ctx, false)
}

/// Parses the value part after a `dm:` / `date:` / `日期:` prefix.
pub fn parse_prefixed_date_expr(rest: &str, ctx: &DateContext) -> Option<DateMatch> {
    parse_expr_with_mode(rest, ctx, true)
}

/// Tries to coalesce a 3-word or 2-word unquoted phrase into a single `DateMatch`.
/// Returns `(words_consumed, DateMatch)`.
pub fn try_parse_multi_word_date(words: &[&str], ctx: &DateContext) -> Option<(usize, DateMatch)> {
    // 3-word patterns first
    if words.len() >= 3 {
        let w0 = words[0].to_ascii_lowercase();
        let w1 = words[1].to_ascii_lowercase();
        let w2 = words[2].to_ascii_lowercase();

        // "last 7 days" / "past 3 weeks" / "last 24 hours"
        if (w0 == "last" || w0 == "past") && parse_pos_int_or_cn(&w1).is_some() {
            let joined = format!("{w0}{w1}{w2}");
            if let Some(dm) = parse_bare_date_expr(&joined, ctx) {
                return Some((3, dm));
            }
        }
        // "3 days ago"
        if w2 == "ago" && parse_pos_int_or_cn(&w0).is_some() {
            let joined = format!("{w0}{w1}ago");
            if let Some(dm) = parse_bare_date_expr(&joined, ctx) {
                return Some((3, dm));
            }
        }
        // "最近 3 天" / "近 7 天" / "过去 2 周"
        if matches!(words[0], "最近" | "近" | "过去") {
            let joined = format!("{}{}{}", words[0], words[1], words[2]);
            if let Some(dm) = parse_bare_date_expr(&joined, ctx) {
                return Some((3, dm));
            }
        }
        // "10/20 to 10/25" / "10月1日 至 10月25日" / "yesterday 到 today"
        if matches!(w1.as_str(), "to" | "至" | "到" | "~" | "-") {
            if let (Some((a, _)), Some((_, b))) = (
                parse_single_atom(words[0], ctx, false),
                parse_single_atom(words[2], ctx, false),
            ) {
                let disp = format_date_range_badge(Some(a), Some(b), ctx);
                return Some((
                    3,
                    DateMatch {
                        min_sec: Some(a),
                        max_sec: Some(b),
                        display: disp,
                    },
                ));
            }
        }
        // "10月 25 日" / "10月 25 号"
        if words[0].ends_with('月')
            && parse_1_or_2_digits(words[1]).is_some()
            && matches!(words[2], "日" | "号")
        {
            let joined = format!("{}{}{}", words[0], words[1], words[2]);
            if let Some(dm) = parse_bare_date_expr(&joined, ctx) {
                return Some((3, dm));
            }
        }
    }

    // 2-word patterns
    if words.len() >= 2 {
        let w0 = words[0].to_ascii_lowercase();
        let w1 = words[1].to_ascii_lowercase();

        // "this week", "last week", "past week", "this month", "last month", "this year", "last year"
        if matches!(w0.as_str(), "this" | "last" | "past")
            && matches!(w1.as_str(), "week" | "month" | "year")
        {
            let joined = format!("{w0}{w1}");
            if let Some(dm) = parse_bare_date_expr(&joined, ctx) {
                return Some((2, dm));
            }
        }
        // "10月 25" / "10月 25日" / "2026年 10月" / "最近 3天" / "近 3天" / "3 天内" / "3 天前"
        if words[0].ends_with('月')
            || words[0].ends_with('年')
            || matches!(words[0], "最近" | "近" | "过去")
            || parse_pos_int_or_cn(words[0]).is_some()
        {
            let joined = format!("{}{}", words[0], words[1]);
            if let Some(dm) = parse_bare_date_expr(&joined, ctx) {
                return Some((2, dm));
            }
        }
    }

    None
}

/// Scans `input` using Lighthing's query tokenization rules (ignoring quoted `"..."` phrases
/// and returning empty when `opts.regex` is enabled) to locate every active date-filter span.
pub fn find_date_filter_spans(input: &str, opts: &SearchOptions) -> Vec<DateTokenSpan> {
    if opts.regex || input.trim().is_empty() {
        return Vec::new();
    }
    #[derive(Clone, Copy)]
    enum RawTok<'a> {
        Word { start: usize, end: usize, text: &'a str },
        Not { start: usize, end: usize },
        Sep,
    }

    let bytes = input.as_bytes();
    let mut raw_tokens = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'|' | b'(' | b')' => {
                raw_tokens.push(RawTok::Sep);
                i += 1;
            }
            b'!' => {
                raw_tokens.push(RawTok::Not {
                    start: i,
                    end: i + 1,
                });
                i += 1;
            }
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'"' {
                    i += 1;
                }
                raw_tokens.push(RawTok::Sep);
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'|' | b'(' | b')')
                {
                    i += 1;
                }
                let word = &input[start..i];
                if !word.is_empty() {
                    if opts.allow_literal_operators {
                        match word {
                            "OR" | "AND" => {
                                raw_tokens.push(RawTok::Sep);
                                continue;
                            }
                            "NOT" => {
                                raw_tokens.push(RawTok::Not { start, end: i });
                                continue;
                            }
                            _ => {}
                        }
                    }
                    raw_tokens.push(RawTok::Word {
                        start,
                        end: i,
                        text: word,
                    });
                }
            }
        }
    }

    let ctx = DateContext::from_opts(opts);
    let mut out = Vec::new();
    let mut idx = 0usize;
    let mut pending_not: Option<(usize, usize)> = None;

    while idx < raw_tokens.len() {
        match raw_tokens[idx] {
            RawTok::Sep => {
                pending_not = None;
                idx += 1;
            }
            RawTok::Not { start, end } => {
                pending_not = Some((start, end));
                idx += 1;
            }
            RawTok::Word { start, end, text } => {
                // Collect up to 3 consecutive Word tokens for multi-word phrase check
                let mut w_slice = [text, "", ""];
                let mut w_ends = [end, 0, 0];
                let mut w_count = 1usize;
                for offset in 1..=2 {
                    if let Some(RawTok::Word { end: e2, text: t2, .. }) =
                        raw_tokens.get(idx + offset).copied()
                    {
                        w_slice[offset] = t2;
                        w_ends[offset] = e2;
                        w_count += 1;
                    } else {
                        break;
                    }
                }

                if opts.natural_date_keywords && w_count >= 2 {
                    if let Some((used, dm)) = try_parse_multi_word_date(&w_slice[..w_count], &ctx) {
                        let span_start = pending_not.map_or(start, |(ns, _)| ns);
                        out.push(DateTokenSpan {
                            byte_start: span_start,
                            byte_end: w_ends[used - 1],
                            negated: pending_not.is_some(),
                            min_sec: dm.min_sec,
                            max_sec: dm.max_sec,
                            label: dm.display,
                        });
                        pending_not = None;
                        idx += used;
                        continue;
                    }
                }

                if let Some(rest) = strip_date_field_prefix(text) {
                    let dm = parse_prefixed_date_expr(rest, &ctx);
                    let span_start = pending_not.map_or(start, |(ns, _)| ns);
                    let (min_sec, max_sec, label) = match dm {
                        Some(d) => (d.min_sec, d.max_sec, d.display),
                        None => (Some(1), Some(0), String::from("invalid")),
                    };
                    out.push(DateTokenSpan {
                        byte_start: span_start,
                        byte_end: end,
                        negated: pending_not.is_some(),
                        min_sec,
                        max_sec,
                        label,
                    });
                    pending_not = None;
                    idx += 1;
                    continue;
                }

                if opts.natural_date_keywords {
                    if let Some(dm) = parse_bare_date_expr(text, &ctx) {
                        let span_start = pending_not.map_or(start, |(ns, _)| ns);
                        out.push(DateTokenSpan {
                            byte_start: span_start,
                            byte_end: end,
                            negated: pending_not.is_some(),
                            min_sec: dm.min_sec,
                            max_sec: dm.max_sec,
                            label: dm.display,
                        });
                        pending_not = None;
                        idx += 1;
                        continue;
                    }
                }

                pending_not = None;
                idx += 1;
            }
        }
    }

    out
}

/// Removes all detected date-filter spans from `input` and normalizes spacing.
pub fn strip_date_filter_tokens(input: &str, opts: &SearchOptions) -> String {
    let spans = find_date_filter_spans(input, opts);
    if spans.is_empty() {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    for sp in &spans {
        if sp.byte_start > cursor && sp.byte_start <= input.len() {
            out.push_str(&input[cursor..sp.byte_start]);
        }
        cursor = sp.byte_end.min(input.len());
    }
    if cursor < input.len() {
        out.push_str(&input[cursor..]);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx() -> DateContext {
        // Fixed moment: 2026-11-30 11:30:00 +08:00 (Monday!)
        // UTC: 2026-11-30 03:30:00
        let days = days_from_civil(2026, 11, 30).unwrap();
        let now_sec = (days * 86_400 + 3 * 3600 + 30 * 60) as u32;
        let opts = SearchOptions {
            now_unix_sec: Some(now_sec),
            tz_offset_sec: Some(8 * 3600),
            ..Default::default()
        };
        DateContext::from_opts(&opts)
    }

    #[test]
    fn civil_and_timezone_bounds_exact() {
        let ctx = test_ctx();
        assert_eq!((ctx.year, ctx.month, ctx.day), (2026, 11, 30));
        assert_eq!(ctx.weekday_mon0, 0); // Monday

        let today = parse_bare_date_expr("today", &ctx).unwrap();
        let lo = today.min_sec.unwrap();
        let hi = today.max_sec.unwrap();
        // Local 2026-11-30 00:00:00 +08:00 == UTC 2026-11-29 16:00:00
        assert_eq!(format_local_ymd(lo, 8 * 3600), (2026, 11, 30));
        assert_eq!(format_local_ymd(hi, 8 * 3600), (2026, 11, 30));
        assert_eq!(hi - lo, 86_399);
        assert_eq!(lo % 86_400, 16 * 3600);
    }

    #[test]
    fn english_chinese_pinyin_calendar_equivalence() {
        let ctx = test_ctx();

        for q in ["today", "今天", "今日", "jintian", "jinri", "2026-11-30", "11/30", "11月30"] {
            let m = parse_bare_date_expr(q, &ctx).unwrap_or_else(|| panic!("failed on {q}"));
            let expect = local_day_bounds_utc(ctx.local_days, ctx.tz_offset_sec);
            assert_eq!((m.min_sec, m.max_sec), (Some(expect.0), Some(expect.1)), "for {q}");
        }

        for q in ["yesterday", "昨天", "昨日", "zuotian", "zuori", "11/29", "11月29日"] {
            let m = parse_bare_date_expr(q, &ctx).unwrap_or_else(|| panic!("failed on {q}"));
            let expect = local_day_bounds_utc(ctx.local_days - 1, ctx.tz_offset_sec);
            assert_eq!((m.min_sec, m.max_sec), (Some(expect.0), Some(expect.1)), "for {q}");
        }

        // Last week: Monday 2026-11-23 .. Sunday 2026-11-29
        let lw_start = local_day_start_utc(days_from_civil(2026, 11, 23).unwrap(), ctx.tz_offset_sec);
        let lw_end = local_day_bounds_utc(days_from_civil(2026, 11, 29).unwrap(), ctx.tz_offset_sec).1;
        for q in ["lastweek", "上周", "上星期", "shangzhou", "shangxingqi"] {
            let m = parse_bare_date_expr(q, &ctx).unwrap_or_else(|| panic!("failed on {q}"));
            assert_eq!((m.min_sec, m.max_sec), (Some(lw_start), Some(lw_end)), "for {q}");
        }

        // 10/25 == 10月25 == 2026-10-25
        let oct25_a = parse_bare_date_expr("10/25", &ctx).unwrap();
        let oct25_b = parse_bare_date_expr("10月25", &ctx).unwrap();
        let oct25_c = parse_bare_date_expr("2026-10-25", &ctx).unwrap();
        assert_eq!(oct25_a.min_sec, oct25_b.min_sec);
        assert_eq!(oct25_b.min_sec, oct25_c.min_sec);
        assert_eq!(oct25_a.display, "10-25");
    }

    #[test]
    fn smart_year_rollback_and_non_false_positives() {
        // Suppose today is 2026-01-10: typing `12/25` resolves to 2025-12-25.
        let jan_days = days_from_civil(2026, 1, 10).unwrap();
        let opts = SearchOptions {
            now_unix_sec: Some((jan_days * 86_400 + 3600) as u32),
            tz_offset_sec: Some(8 * 3600),
            ..Default::default()
        };
        let jan_ctx = DateContext::from_opts(&opts);
        let dec25 = parse_bare_date_expr("12/25", &jan_ctx).unwrap();
        assert_eq!(format_local_ymd(dec25.min_sec.unwrap(), 8 * 3600), (2025, 12, 25));

        // Ambiguous or non-date tokens must NOT trigger bare date filters
        for non_date in ["docs/spec", "src/main.rs", "2026", "10-25", "jt", "zt", "2/30", "13/1", "foo.bar.baz"] {
            assert!(
                parse_bare_date_expr(non_date, &jan_ctx).is_none(),
                "false positive on {non_date}"
            );
        }

        // But prefixed `dm:2025` and `dm:10-25` DO work!
        let dm_y = parse_prefixed_date_expr("2025", &jan_ctx).unwrap();
        assert_eq!(format_local_ymd(dm_y.min_sec.unwrap(), 8 * 3600), (2025, 1, 1));
        assert_eq!(format_local_ymd(dm_y.max_sec.unwrap(), 8 * 3600), (2025, 12, 31));
        assert!(parse_prefixed_date_expr("10-25", &jan_ctx).is_some());
    }

    #[test]
    fn rolling_durations_and_multiword_and_strip() {
        let ctx = test_ctx();
        let d3_cn = parse_bare_date_expr("近3天", &ctx).unwrap();
        let d3_cn_num = parse_bare_date_expr("近三天", &ctx).unwrap();
        let d3_py = parse_bare_date_expr("jin3tian", &ctx).unwrap();
        let d3_en = parse_bare_date_expr("last3days", &ctx).unwrap();
        assert_eq!((d3_cn.min_sec, d3_cn.max_sec), (d3_cn_num.min_sec, d3_cn_num.max_sec));
        assert_eq!((d3_cn.min_sec, d3_cn.max_sec), (d3_py.min_sec, d3_py.max_sec));
        assert_eq!((d3_cn.min_sec, d3_cn.max_sec), (d3_en.min_sec, d3_en.max_sec));

        let (used, mw) = try_parse_multi_word_date(&["last", "week", "*.rs"], &ctx).unwrap();
        assert_eq!(used, 2);
        assert_eq!(mw.display, "11-23..11-29");

        let opts = SearchOptions {
            now_unix_sec: Some(ctx.now_sec),
            tz_offset_sec: Some(8 * 3600),
            ..Default::default()
        };
        let spans = find_date_filter_spans("yesterday *.MP4", &opts);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].label, "11-29");
        assert_eq!(strip_date_filter_tokens("yesterday *.MP4", &opts), "*.MP4");
        assert_eq!(strip_date_filter_tokens("*.c 10月25", &opts), "*.c");
        assert!(find_date_filter_spans("\"yesterday\" *.MP4", &opts).is_empty());

        let disabled = SearchOptions {
            natural_date_keywords: false,
            ..opts
        };
        assert!(find_date_filter_spans("yesterday 10/25 *.MP4", &disabled).is_empty());
        assert_eq!(find_date_filter_spans("dm:yesterday 10/25 *.MP4", &disabled).len(), 1);
        assert_eq!(strip_date_filter_tokens("yesterday *.MP4", &disabled), "yesterday *.MP4");
    }
}
