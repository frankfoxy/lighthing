use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::date_query::{
    parse_bare_date_expr, parse_prefixed_date_expr, strip_date_field_prefix,
    try_parse_multi_word_date, DateContext,
};
use crate::format::{
    contains_ascii_ci, pack_trigram, DirTable, ExtTable, FLAG_IS_DIR, FLAG_NON_ASCII, PARENT_MASK,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    #[default]
    Name,
    Path,
    Size,
    Modified,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FutureMtimeMode {
    #[default]
    PushToEnd,
    Exclude,
    Normal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WholeMatchMode {
    #[default]
    Off,
    Word,
    FullName,
}

impl WholeMatchMode {
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Word,
            Self::Word => Self::FullName,
            Self::FullName => Self::Off,
        }
    }
}

#[inline]
const fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchOptions {
    pub query: String,
    pub limit: usize,
    pub offset: usize,
    pub sort: SortKey,
    pub ascending: bool,
    pub folders_first: bool,
    pub match_case: bool,
    pub whole_word: bool,
    pub whole_name: bool,
    pub match_path: bool,
    pub regex: bool,
    pub pinyin: bool,
    pub compute_total_size: bool,
    pub future_mtime_mode: FutureMtimeMode,
    pub now_unix_sec: Option<u32>,
    #[serde(default)]
    pub tz_offset_sec: Option<i32>,
    #[serde(default = "default_true")]
    pub match_whole_filename_wildcards: bool,
    pub allow_literal_operators: bool,
    #[serde(default = "default_true")]
    pub replace_forward_slashes: bool,
    #[serde(default = "default_true")]
    pub natural_date_keywords: bool,
    pub or_precedence: bool,
}

impl SearchOptions {
    pub fn whole_mode(&self) -> WholeMatchMode {
        if self.whole_name {
            WholeMatchMode::FullName
        } else if self.whole_word {
            WholeMatchMode::Word
        } else {
            WholeMatchMode::Off
        }
    }
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            query: String::new(),
            limit: 50,
            offset: 0,
            sort: SortKey::Name,
            ascending: true,
            folders_first: false,
            match_case: false,
            whole_word: false,
            whole_name: false,
            match_path: false,
            regex: false,
            pinyin: false,
            compute_total_size: false,
            future_mtime_mode: FutureMtimeMode::PushToEnd,
            now_unix_sec: None,
            tz_offset_sec: None,
            match_whole_filename_wildcards: true,
            allow_literal_operators: false,
            replace_forward_slashes: true,
            natural_date_keywords: true,
            or_precedence: false,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Expr {
    All,
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Not(Box<Expr>),
    Text {
        raw: String,
        lower: String,
        is_ascii: bool,
    },
    PathText {
        raw: String,
        lower: String,
    },
    ParentDir {
        raw: String,
        lower: String,
    },
    Wildcard {
        raw: String,
        lower: String,
        is_ascii: bool,
        has_sep: bool,
    },
    Regex {
        pattern: String,
        match_case: bool,
        match_path: bool,
    },
    Ext(Vec<String>),
    FileOnly,
    FolderOnly,
    SizeRange { min: Option<u64>, max: Option<u64> },
    ModifiedRange { min_sec: Option<u32>, max_sec: Option<u32> },
    Never,
}

#[derive(Clone, Debug)]
pub enum CompiledPred {
    Text {
        raw: String,
        lower: String,
        is_ascii: bool,
        match_case: bool,
        whole_mode: WholeMatchMode,
        match_path: bool,
        pinyin: bool,
        dir_bitset: Option<Vec<u64>>,
    },
    PathMask { bitset: Vec<u64> },
    ParentDirIds { ids: Vec<u32> },
    PathExact {
        needle: String,
        match_case: bool,
    },
    Wildcard {
        raw: String,
        lower: String,
        is_ascii: bool,
        match_case: bool,
        match_path: bool,
    },
    Regex {
        re: Regex,
        match_path: bool,
    },
    ExtIds { ids: Vec<u16> },
    FileOnly,
    FolderOnly,
    SizeRange { min: Option<u64>, max: Option<u64> },
    ModifiedRange { min_sec: Option<u32>, max_sec: Option<u32> },
    Never,
}

#[derive(Clone, Debug)]
pub enum CompiledExpr {
    All,
    And(Vec<CompiledExpr>),
    Or(Vec<CompiledExpr>),
    Not(Box<CompiledExpr>),
    Pred(CompiledPred),
}

#[derive(Clone, Debug)]
pub enum TrigramPlan {
    FullScan,
    Empty,
    And(Vec<TrigramPlan>),
    Or(Vec<TrigramPlan>),
    Trigrams(Vec<u32>),
    ExtIds(Vec<u16>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    Phrase(String),
    DateRange {
        min_sec: Option<u32>,
        max_sec: Option<u32>,
    },
    Or,
    Not,
    LParen,
    RParen,
}

fn tokenize_with_opts(input: &str, allow_literal_ops: bool) -> Vec<Token> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'|' => {
                out.push(Token::Or);
                i += 1;
            }
            b'!' => {
                out.push(Token::Not);
                i += 1;
            }
            b'(' => {
                out.push(Token::LParen);
                i += 1;
            }
            b')' => {
                out.push(Token::RParen);
                i += 1;
            }
            b'"' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                let s = &input[start..i];
                if !s.is_empty() {
                    out.push(Token::Phrase(s.to_string()));
                }
                if i < bytes.len() && bytes[i] == b'"' {
                    i += 1;
                }
            }
            _ => {
                let start = i;
                let mut in_quote = false;
                while i < bytes.len()
                    && (in_quote
                        || (!bytes[i].is_ascii_whitespace()
                            && !matches!(bytes[i], b'|' | b'(' | b')')))
                {
                    if bytes[i] == b'"' {
                        in_quote = !in_quote;
                    }
                    i += 1;
                }
                let word = &input[start..i];
                if !word.is_empty() {
                    if allow_literal_ops {
                        match word {
                            "OR" => out.push(Token::Or),
                            "NOT" => out.push(Token::Not),
                            "AND" => {}
                            _ => out.push(Token::Word(word.to_string())),
                        }
                    } else {
                        out.push(Token::Word(word.to_string()));
                    }
                }
            }
        }
    }
    out
}

fn coalesce_date_tokens(tokens: Vec<Token>, date_ctx: &DateContext) -> Vec<Token> {
    if tokens.len() < 2 {
        return tokens;
    }
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0usize;
    while i < tokens.len() {
        if let Token::Word(w0) = &tokens[i] {
            let mut words: [&str; 3] = [w0.as_str(), "", ""];
            let mut w_count = 1usize;
            for (off, slot) in words.iter_mut().enumerate().skip(1) {
                if let Some(Token::Word(wn)) = tokens.get(i + off) {
                    *slot = wn.as_str();
                    w_count += 1;
                } else {
                    break;
                }
            }
            if w_count >= 2 {
                if let Some((used, dm)) = try_parse_multi_word_date(&words[..w_count], date_ctx) {
                    out.push(Token::DateRange {
                        min_sec: dm.min_sec,
                        max_sec: dm.max_sec,
                    });
                    i += used;
                    continue;
                }
            }
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    out
}

pub fn parse_query(input: &str) -> Expr {
    parse_query_with_opts(input, &SearchOptions::default())
}

pub fn parse_query_with_opts(input: &str, opts: &SearchOptions) -> Expr {
    if opts.regex {
        let q = input.trim();
        if q.is_empty() {
            return Expr::All;
        }
        return Expr::Regex {
            pattern: q.to_string(),
            match_case: opts.match_case,
            match_path: opts.match_path,
        };
    }
    let tokens = tokenize_with_opts(input, opts.allow_literal_operators);
    if tokens.is_empty() {
        return Expr::All;
    }
    let date_ctx = DateContext::from_opts(opts);
    let tokens = if opts.natural_date_keywords {
        coalesce_date_tokens(tokens, &date_ctx)
    } else {
        tokens
    };
    let mut pos = 0usize;
    parse_top(
        &tokens,
        &mut pos,
        &date_ctx,
        opts.or_precedence,
        opts.replace_forward_slashes,
        opts.match_whole_filename_wildcards,
        opts.natural_date_keywords,
        0,
    )
}

const MAX_PARSE_DEPTH: usize = 64;

#[allow(clippy::too_many_arguments)]
fn parse_top(
    tokens: &[Token],
    pos: &mut usize,
    date_ctx: &DateContext,
    or_precedence: bool,
    replace_slashes: bool,
    whole_wildcards: bool,
    natural_date_keywords: bool,
    depth: usize,
) -> Expr {
    if depth >= MAX_PARSE_DEPTH {
        return Expr::Never;
    }
    if or_precedence {
        parse_and_outer(
            tokens,
            pos,
            date_ctx,
            replace_slashes,
            whole_wildcards,
            natural_date_keywords,
            depth,
        )
    } else {
        parse_or(
            tokens,
            pos,
            date_ctx,
            replace_slashes,
            whole_wildcards,
            natural_date_keywords,
            depth,
        )
    }
}

fn parse_or(
    tokens: &[Token],
    pos: &mut usize,
    date_ctx: &DateContext,
    replace_slashes: bool,
    whole_wildcards: bool,
    natural_date_keywords: bool,
    depth: usize,
) -> Expr {
    let mut branches = vec![parse_and(
        tokens,
        pos,
        date_ctx,
        replace_slashes,
        whole_wildcards,
        natural_date_keywords,
        depth,
    )];
    while *pos < tokens.len() && tokens[*pos] == Token::Or {
        *pos += 1;
        branches.push(parse_and(
            tokens,
            pos,
            date_ctx,
            replace_slashes,
            whole_wildcards,
            natural_date_keywords,
            depth,
        ));
    }
    if branches.len() == 1 {
        branches.pop().unwrap()
    } else {
        Expr::Or(branches)
    }
}

fn parse_and(
    tokens: &[Token],
    pos: &mut usize,
    date_ctx: &DateContext,
    replace_slashes: bool,
    whole_wildcards: bool,
    natural_date_keywords: bool,
    depth: usize,
) -> Expr {
    let mut parts = Vec::new();
    while *pos < tokens.len() {
        match &tokens[*pos] {
            Token::Or | Token::RParen => break,
            _ => parts.push(parse_not(
                tokens,
                pos,
                date_ctx,
                false,
                replace_slashes,
                whole_wildcards,
                natural_date_keywords,
                depth,
            )),
        }
    }
    if parts.is_empty() {
        Expr::All
    } else if parts.len() == 1 {
        parts.pop().unwrap()
    } else {
        Expr::And(parts)
    }
}

fn parse_and_outer(
    tokens: &[Token],
    pos: &mut usize,
    date_ctx: &DateContext,
    replace_slashes: bool,
    whole_wildcards: bool,
    natural_date_keywords: bool,
    depth: usize,
) -> Expr {
    let mut parts = Vec::new();
    while *pos < tokens.len() {
        if tokens[*pos] == Token::RParen {
            break;
        }
        parts.push(parse_or_inner(
            tokens,
            pos,
            date_ctx,
            replace_slashes,
            whole_wildcards,
            natural_date_keywords,
            depth,
        ));
    }
    if parts.is_empty() {
        Expr::All
    } else if parts.len() == 1 {
        parts.pop().unwrap()
    } else {
        Expr::And(parts)
    }
}

fn parse_or_inner(
    tokens: &[Token],
    pos: &mut usize,
    date_ctx: &DateContext,
    replace_slashes: bool,
    whole_wildcards: bool,
    natural_date_keywords: bool,
    depth: usize,
) -> Expr {
    let mut branches = vec![parse_not(
        tokens,
        pos,
        date_ctx,
        true,
        replace_slashes,
        whole_wildcards,
        natural_date_keywords,
        depth,
    )];
    while *pos < tokens.len() && tokens[*pos] == Token::Or {
        *pos += 1;
        branches.push(parse_not(
            tokens,
            pos,
            date_ctx,
            true,
            replace_slashes,
            whole_wildcards,
            natural_date_keywords,
            depth,
        ));
    }
    if branches.len() == 1 {
        branches.pop().unwrap()
    } else {
        Expr::Or(branches)
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_not(
    tokens: &[Token],
    pos: &mut usize,
    date_ctx: &DateContext,
    or_precedence: bool,
    replace_slashes: bool,
    whole_wildcards: bool,
    natural_date_keywords: bool,
    depth: usize,
) -> Expr {
    let mut neg = false;
    while *pos < tokens.len() && tokens[*pos] == Token::Not {
        *pos += 1;
        neg = !neg;
    }
    let inner = parse_atom(
        tokens,
        pos,
        date_ctx,
        or_precedence,
        replace_slashes,
        whole_wildcards,
        natural_date_keywords,
        depth,
    );
    if neg {
        Expr::Not(Box::new(inner))
    } else {
        inner
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_atom(
    tokens: &[Token],
    pos: &mut usize,
    date_ctx: &DateContext,
    or_precedence: bool,
    replace_slashes: bool,
    whole_wildcards: bool,
    natural_date_keywords: bool,
    depth: usize,
) -> Expr {
    if *pos >= tokens.len() {
        return Expr::All;
    }
    match &tokens[*pos] {
        Token::LParen => {
            *pos += 1;
            let e = parse_top(
                tokens,
                pos,
                date_ctx,
                or_precedence,
                replace_slashes,
                whole_wildcards,
                natural_date_keywords,
                depth + 1,
            );
            if *pos < tokens.len() && tokens[*pos] == Token::RParen {
                *pos += 1;
            }
            e
        }
        Token::Phrase(s) => {
            *pos += 1;
            let raw = if replace_slashes && s.contains('/') {
                s.replace('/', "\\")
            } else {
                s.clone()
            };
            let lower = raw.to_lowercase();
            let is_ascii = lower.is_ascii();
            Expr::Text {
                raw,
                lower,
                is_ascii,
            }
        }
        Token::DateRange { min_sec, max_sec } => {
            *pos += 1;
            Expr::ModifiedRange {
                min_sec: *min_sec,
                max_sec: *max_sec,
            }
        }
        Token::Word(w) => {
            *pos += 1;
            parse_word(w, date_ctx, replace_slashes, whole_wildcards, natural_date_keywords)
        }
        _ => {
            *pos += 1;
            Expr::All
        }
    }
}

fn strip_outer_quotes(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed.trim_matches('"')
    }
}

fn normalize_parent_dir_target(raw: &str, replace_slashes: bool) -> String {
    let mut s = strip_outer_quotes(raw).to_string();
    if replace_slashes && s.contains('/') {
        s = s.replace('/', "\\");
    }
    if s.len() >= 4 && s.starts_with(r"\\?\") {
        if s.len() >= 8 && s[4..8].eq_ignore_ascii_case(r"UNC\") {
            s = format!(r"\\{}", &s[8..]);
        } else {
            s = s[4..].to_string();
        }
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    if s.len() == 3 && s.as_bytes()[0].is_ascii_alphabetic() && s.ends_with(":\\") {
        s.pop();
    }
    s
}

fn parse_word(
    w: &str,
    date_ctx: &DateContext,
    replace_slashes: bool,
    whole_wildcards: bool,
    natural_date_keywords: bool,
) -> Expr {
    let wl = w.to_lowercase();
    if wl == "file:" {
        return Expr::FileOnly;
    }
    if wl == "folder:" {
        return Expr::FolderOnly;
    }
    if let Some(rest) = wl.strip_prefix("ext:") {
        let exts: Vec<String> = rest
            .split(';')
            .map(|s| s.trim_start_matches('.').to_string())
            .filter(|s| !s.is_empty())
            .collect();
        return if exts.is_empty() { Expr::Never } else { Expr::Ext(exts) };
    }
    if wl.starts_with("parent:") {
        let norm_raw = normalize_parent_dir_target(&w[7..], replace_slashes);
        if norm_raw.is_empty() {
            return Expr::All;
        }
        let norm_lower = norm_raw.to_lowercase();
        return Expr::ParentDir {
            raw: norm_raw,
            lower: norm_lower,
        };
    }
    if wl.starts_with("path:") {
        let raw_rest = strip_outer_quotes(&w[5..]);
        let rest_l = raw_rest.to_lowercase();
        if rest_l.is_empty() {
            return Expr::All;
        }
        let norm_raw = if replace_slashes && raw_rest.contains('/') {
            raw_rest.replace('/', "\\")
        } else {
            raw_rest.to_string()
        };
        let norm_lower = if replace_slashes && rest_l.contains('/') {
            rest_l.replace('/', "\\")
        } else {
            rest_l
        };
        if norm_lower.contains('*') || norm_lower.contains('?') {
            return make_wildcard_expr(
                &norm_raw,
                &norm_lower,
                true,
                replace_slashes,
                whole_wildcards,
            );
        }
        return Expr::PathText {
            raw: norm_raw,
            lower: norm_lower,
        };
    }
    if let Some(rest) = wl.strip_prefix("size:") {
        return parse_size_expr(rest);
    }
    if let Some(rest) = strip_date_field_prefix(w) {
        return match parse_prefixed_date_expr(rest, date_ctx) {
            Some(dm) => Expr::ModifiedRange {
                min_sec: dm.min_sec,
                max_sec: dm.max_sec,
            },
            None => Expr::Never,
        };
    }
    if wl.starts_with("regex:") {
        let pat = &w[6..];
        return if pat.is_empty() {
            Expr::All
        } else {
            Expr::Regex {
                pattern: pat.to_string(),
                match_case: false,
                match_path: false,
            }
        };
    }
    if natural_date_keywords {
        if let Some(dm) = parse_bare_date_expr(w, date_ctx) {
            return Expr::ModifiedRange {
                min_sec: dm.min_sec,
                max_sec: dm.max_sec,
            };
        }
    }
    if wl.contains('*') || wl.contains('?') {
        return make_wildcard_expr(w, &wl, false, replace_slashes, whole_wildcards);
    }
    if wl.contains('\\') || (replace_slashes && wl.contains('/')) {
        let normalized_l = if replace_slashes { wl.replace('/', "\\") } else { wl };
        let normalized_r = if replace_slashes { w.replace('/', "\\") } else { w.to_string() };
        return Expr::PathText {
            raw: normalized_r,
            lower: normalized_l,
        };
    }
    let is_ascii = wl.is_ascii();
    Expr::Text {
        raw: w.to_string(),
        lower: wl,
        is_ascii,
    }
}

fn make_wildcard_expr(
    raw: &str,
    lower: &str,
    force_path: bool,
    replace_slashes: bool,
    whole_wildcards: bool,
) -> Expr {
    let mut norm_r = if replace_slashes { raw.replace('/', "\\") } else { raw.to_string() };
    let mut norm_l = if replace_slashes { lower.replace('/', "\\") } else { lower.to_string() };
    let has_sep = force_path || norm_l.contains('\\');
    if norm_l.contains('\\') {
        let b = norm_l.as_bytes();
        let has_anchor = b.starts_with(b"*")
            || b.starts_with(b"?")
            || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':');
        if norm_l.starts_with('\\') {
            norm_r.insert(0, '*');
            norm_l.insert(0, '*');
        } else if !has_anchor {
            norm_r = format!("*\\{norm_r}");
            norm_l = format!("*\\{norm_l}");
        }
    } else if !whole_wildcards && !has_sep {
        if !norm_r.starts_with('*') {
            norm_r.insert(0, '*');
            norm_l.insert(0, '*');
        }
        if !norm_r.ends_with('*') {
            norm_r.push('*');
            norm_l.push('*');
        }
    }
    let is_ascii = norm_l.is_ascii();
    Expr::Wildcard {
        raw: norm_r,
        lower: norm_l,
        is_ascii,
        has_sep,
    }
}

fn parse_size_val(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let num: u64 = s[..split].parse().ok()?;
    let unit = &s[split..];
    let mult: u64 = match unit {
        "" | "b" => 1,
        "k" | "kb" => 1024,
        "m" | "mb" => 1024 * 1024,
        "g" | "gb" => 1024 * 1024 * 1024,
        "t" | "tb" => 1024 * 1024 * 1024 * 1024,
        _ => return None,
    };
    Some(num.saturating_mul(mult))
}

fn parse_size_expr(rest: &str) -> Expr {
    if rest.is_empty() {
        return Expr::Never;
    }
    if let Some((a, b)) = rest.split_once("..") {
        let min = if a.is_empty() { None } else { parse_size_val(a) };
        let max = if b.is_empty() { None } else { parse_size_val(b) };
        if (!a.is_empty() && min.is_none()) || (!b.is_empty() && max.is_none()) {
            return Expr::Never;
        }
        return Expr::SizeRange { min, max };
    }
    if let Some(v) = rest.strip_prefix(">=") {
        return match parse_size_val(v) {
            Some(n) => Expr::SizeRange { min: Some(n), max: None },
            None => Expr::Never,
        };
    }
    if let Some(v) = rest.strip_prefix("<=") {
        return match parse_size_val(v) {
            Some(n) => Expr::SizeRange { min: None, max: Some(n) },
            None => Expr::Never,
        };
    }
    if let Some(v) = rest.strip_prefix('>') {
        return match parse_size_val(v) {
            Some(n) => Expr::SizeRange { min: Some(n.saturating_add(1)), max: None },
            None => Expr::Never,
        };
    }
    if let Some(v) = rest.strip_prefix('<') {
        return match parse_size_val(v) {
            Some(n) if n > 0 => Expr::SizeRange { min: None, max: Some(n - 1) },
            _ => Expr::Never,
        };
    }
    match parse_size_val(rest) {
        Some(n) => Expr::SizeRange { min: Some(n), max: Some(n) },
        None => Expr::Never,
    }
}

pub fn expr_needs_dir_table(e: &Expr, opts: &SearchOptions) -> bool {
    match e {
        Expr::PathText { .. } | Expr::ParentDir { .. } => true,
        Expr::Text { .. } => opts.match_path,
        Expr::Regex { match_path, .. } => *match_path || opts.match_path,
        Expr::And(v) | Expr::Or(v) => v.iter().any(|x| expr_needs_dir_table(x, opts)),
        Expr::Not(x) => expr_needs_dir_table(x, opts),
        _ => false,
    }
}

pub fn compile_expr(expr: &Expr, dirs: &DirTable, exts: &ExtTable) -> CompiledExpr {
    compile_expr_with_opts(expr, dirs, exts, &SearchOptions::default())
}

/// When Full Name match is active, unquoted space-separated words inside an `AND`
/// conjunction (e.g. `Program Files` or `folder: Program Files`) represent a single
/// filename with spaces while keeping filter modifiers (`folder:`, `ext:`, `!`, etc.) separate.
fn coalesce_and_for_full_name(parts: &[Expr]) -> Option<Vec<Expr>> {
    let text_cnt = parts
        .iter()
        .filter(|p| matches!(p, Expr::Text { .. }))
        .count();
    if text_cnt < 2 {
        return None;
    }
    let mut joined_raw = String::new();
    let mut joined_lower = String::new();
    let mut others = Vec::with_capacity(parts.len() - text_cnt + 1);
    for p in parts {
        if let Expr::Text { raw, lower, .. } = p {
            if !joined_raw.is_empty() {
                joined_raw.push(' ');
                joined_lower.push(' ');
            }
            joined_raw.push_str(raw);
            joined_lower.push_str(lower);
        } else {
            others.push(p.clone());
        }
    }
    let is_ascii = joined_lower.is_ascii();
    others.push(Expr::Text {
        raw: joined_raw,
        lower: joined_lower,
        is_ascii,
    });
    Some(others)
}

fn compiled_expr_cost(c: &CompiledExpr) -> u8 {
    match c {
        CompiledExpr::Pred(
            CompiledPred::Never
            | CompiledPred::FileOnly
            | CompiledPred::FolderOnly
            | CompiledPred::SizeRange { .. }
            | CompiledPred::ModifiedRange { .. }
            | CompiledPred::ExtIds { .. }
            | CompiledPred::ParentDirIds { .. },
        ) => 0,
        CompiledExpr::Pred(CompiledPred::PathMask { .. }) => 1,
        CompiledExpr::Pred(CompiledPred::Text { .. } | CompiledPred::Wildcard { .. }) => 2,
        CompiledExpr::Pred(CompiledPred::PathExact { .. } | CompiledPred::Regex { .. }) => 3,
        _ => 4,
    }
}

pub fn compile_expr_with_opts(
    expr: &Expr,
    dirs: &DirTable,
    exts: &ExtTable,
    opts: &SearchOptions,
) -> CompiledExpr {
    let whole_mode = opts.whole_mode();
    match expr {
        Expr::All => CompiledExpr::All,
        Expr::And(parts) => {
            let norm_parts;
            let eff_parts: &[Expr] = if whole_mode == WholeMatchMode::FullName {
                if let Some(p) = coalesce_and_for_full_name(parts) {
                    norm_parts = p;
                    &norm_parts
                } else {
                    parts
                }
            } else {
                parts
            };
            let mut compiled: Vec<CompiledExpr> = eff_parts
                .iter()
                .map(|p| compile_expr_with_opts(p, dirs, exts, opts))
                .collect();
            if compiled.len() == 1 {
                compiled.into_iter().next().unwrap()
            } else {
                compiled.sort_by_key(compiled_expr_cost);
                CompiledExpr::And(compiled)
            }
        }
        Expr::Or(parts) => CompiledExpr::Or(
            parts
                .iter()
                .map(|p| compile_expr_with_opts(p, dirs, exts, opts))
                .collect(),
        ),
        Expr::Not(inner) => {
            CompiledExpr::Not(Box::new(compile_expr_with_opts(inner, dirs, exts, opts)))
        }
        Expr::Text {
            raw,
            lower,
            is_ascii,
        } => {
            let use_pinyin = opts.pinyin && !opts.match_case && whole_mode == WholeMatchMode::Off;
            let dir_bitset =
                if opts.match_path && !opts.match_case && whole_mode == WholeMatchMode::Off {
                    Some(dirs.build_path_match_bitset_opts(lower, use_pinyin))
                } else {
                    None
                };
            CompiledExpr::Pred(CompiledPred::Text {
                raw: raw.clone(),
                lower: lower.clone(),
                is_ascii: *is_ascii,
                match_case: opts.match_case,
                whole_mode,
                match_path: opts.match_path,
                pinyin: use_pinyin,
                dir_bitset,
            })
        }
        Expr::ParentDir { raw, .. } => {
            let ids = dirs.find_exact_dir_ids(raw, opts.match_case);
            CompiledExpr::Pred(CompiledPred::ParentDirIds { ids })
        }
        Expr::PathText { raw, lower } => {
            if !opts.match_case && !lower.contains('\\') {
                CompiledExpr::Pred(CompiledPred::PathMask {
                    bitset: dirs.build_path_match_bitset(lower),
                })
            } else {
                CompiledExpr::Pred(CompiledPred::PathExact {
                    needle: if opts.match_case {
                        raw.clone()
                    } else {
                        lower.clone()
                    },
                    match_case: opts.match_case,
                })
            }
        }
        Expr::Wildcard {
            raw,
            lower,
            is_ascii,
            has_sep,
        } => CompiledExpr::Pred(CompiledPred::Wildcard {
            raw: raw.clone(),
            lower: lower.clone(),
            is_ascii: *is_ascii,
            match_case: opts.match_case,
            match_path: *has_sep,
        }),
        Expr::Regex {
            pattern,
            match_case,
            match_path,
        } => {
            let case = *match_case || opts.match_case;
            match RegexBuilder::new(pattern).case_insensitive(!case).build() {
                Ok(re) => CompiledExpr::Pred(CompiledPred::Regex {
                    re,
                    match_path: *match_path || opts.match_path,
                }),
                Err(_) => CompiledExpr::Pred(CompiledPred::Never),
            }
        }
        Expr::Ext(raw_exts) => {
            let mut ids = Vec::new();
            for e in raw_exts {
                if let Some(id) = exts.find_id(e) {
                    ids.push(id);
                }
            }
            CompiledExpr::Pred(CompiledPred::ExtIds { ids })
        }
        Expr::FileOnly => CompiledExpr::Pred(CompiledPred::FileOnly),
        Expr::FolderOnly => CompiledExpr::Pred(CompiledPred::FolderOnly),
        Expr::SizeRange { min, max } => CompiledExpr::Pred(CompiledPred::SizeRange {
            min: *min,
            max: *max,
        }),
        Expr::ModifiedRange { min_sec, max_sec } => {
            CompiledExpr::Pred(CompiledPred::ModifiedRange {
                min_sec: *min_sec,
                max_sec: *max_sec,
            })
        }
        Expr::Never => CompiledExpr::Pred(CompiledPred::Never),
    }
}

pub fn as_single_text_query(c: &CompiledExpr) -> Option<(&str, bool)> {
    match c {
        CompiledExpr::Pred(CompiledPred::Text {
            lower,
            is_ascii,
            match_case: false,
            whole_mode: WholeMatchMode::Off,
            match_path: false,
            ..
        }) => Some((lower.as_str(), *is_ascii)),
        _ => None,
    }
}

pub fn as_single_ext_query(c: &CompiledExpr) -> Option<&[u16]> {
    match c {
        CompiledExpr::Pred(CompiledPred::ExtIds { ids }) => Some(ids.as_slice()),
        _ => None,
    }
}

/// Returns `true` if evaluating `c` uses Pinyin matching on non-ASCII entries.
pub fn expr_uses_pinyin(c: &CompiledExpr) -> bool {
    match c {
        CompiledExpr::All => false,
        CompiledExpr::And(parts) | CompiledExpr::Or(parts) => parts.iter().any(expr_uses_pinyin),
        CompiledExpr::Not(inner) => expr_uses_pinyin(inner),
        CompiledExpr::Pred(CompiledPred::Text { pinyin, .. }) => *pinyin,
        _ => false,
    }
}

/// Returns a necessary 26-bit lowercase ASCII letter bitmask required for any candidate
/// in `PinyinIndex` to satisfy `c` (used as an O(1) prefilter before DP matching).
pub fn expr_required_pinyin_mask(c: &CompiledExpr) -> u32 {
    match c {
        CompiledExpr::And(parts) => parts
            .iter()
            .fold(0u32, |acc, p| acc | expr_required_pinyin_mask(p)),
        CompiledExpr::Pred(CompiledPred::Text {
            lower,
            pinyin: true,
            match_path: false,
            ..
        }) => crate::pinyin::query_ascii_letter_mask(lower),
        _ => 0,
    }
}

/// Returns `true` if evaluating `c` requires reading raw entry filename bytes
/// (so Zstd block decompression is needed even when no text trigram prunes blocks).
pub fn expr_needs_name_bytes(c: &CompiledExpr) -> bool {
    match c {
        CompiledExpr::All => false,
        CompiledExpr::And(parts) | CompiledExpr::Or(parts) => {
            parts.iter().any(expr_needs_name_bytes)
        }
        CompiledExpr::Not(inner) => expr_needs_name_bytes(inner),
        CompiledExpr::Pred(pred) => matches!(
            pred,
            CompiledPred::Text { .. }
                | CompiledPred::Wildcard { .. }
                | CompiledPred::Regex { .. }
                | CompiledPred::PathExact { .. }
        ),
    }
}

/// If evaluating `c` requires entries to fall within an overall `mtime_sec` range
/// (and excludes `mtime_sec == 0`), returns `Some((min_sec, max_sec))` so the block
/// scanner can skip entire 512-entry blocks without decompressing Zstd name data.
pub fn expr_required_mtime_bounds(c: &CompiledExpr) -> Option<(Option<u32>, Option<u32>)> {
    match c {
        CompiledExpr::Pred(CompiledPred::ModifiedRange { min_sec, max_sec }) => {
            Some((*min_sec, *max_sec))
        }
        CompiledExpr::And(parts) => {
            let mut has_any = false;
            let mut min_lo: Option<u32> = None;
            let mut max_hi: Option<u32> = None;
            for p in parts {
                if let Some((lo, hi)) = expr_required_mtime_bounds(p) {
                    has_any = true;
                    min_lo = match (min_lo, lo) {
                        (None, x) | (x, None) => x,
                        (Some(a), Some(b)) => Some(a.max(b)),
                    };
                    max_hi = match (max_hi, hi) {
                        (None, x) | (x, None) => x,
                        (Some(a), Some(b)) => Some(a.min(b)),
                    };
                }
            }
            has_any.then_some((min_lo, max_hi))
        }
        CompiledExpr::Or(parts) => {
            if parts.is_empty() {
                return None;
            }
            let mut first = expr_required_mtime_bounds(&parts[0])?;
            for p in &parts[1..] {
                let (lo, hi) = expr_required_mtime_bounds(p)?;
                first.0 = match (first.0, lo) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    _ => None,
                };
                first.1 = match (first.1, hi) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    _ => None,
                };
            }
            if first.0.is_none() && first.1.is_none() {
                None
            } else {
                Some(first)
            }
        }
        _ => None,
    }
}

pub fn build_trigram_plan(c: &CompiledExpr) -> TrigramPlan {
    match c {
        CompiledExpr::All | CompiledExpr::Not(_) => TrigramPlan::FullScan,
        CompiledExpr::Pred(pred) => match pred {
            CompiledPred::Never => TrigramPlan::Empty,
            CompiledPred::ExtIds { ids } => {
                if ids.is_empty() {
                    TrigramPlan::Empty
                } else {
                    TrigramPlan::ExtIds(ids.clone())
                }
            }
            CompiledPred::ParentDirIds { ids } => {
                if ids.is_empty() {
                    TrigramPlan::Empty
                } else {
                    TrigramPlan::FullScan
                }
            }
            CompiledPred::Wildcard {
                lower,
                match_path: false,
                ..
            } => {
                let mut trigs = Vec::new();
                for seg in lower.split(['*', '?']) {
                    let bytes = seg.as_bytes();
                    if bytes.len() >= 3
                        && (seg.is_ascii()
                            || seg.chars().all(|ch| ch.to_uppercase().eq(std::iter::once(ch))))
                    {
                        for w in bytes.windows(3) {
                            trigs.push(pack_trigram(w[0], w[1], w[2]));
                        }
                    }
                }
                if trigs.is_empty() {
                    TrigramPlan::FullScan
                } else {
                    trigs.sort_unstable();
                    trigs.dedup();
                    TrigramPlan::Trigrams(trigs)
                }
            }
            CompiledPred::Text {
                lower,
                is_ascii,
                match_path: false,
                ..
            } => {
                let bytes = lower.as_bytes();
                if bytes.len() < 3 {
                    TrigramPlan::FullScan
                } else if *is_ascii
                    || lower.chars().all(|ch| ch.to_uppercase().eq(std::iter::once(ch)))
                {
                    let mut trigs = Vec::with_capacity(bytes.len() - 2);
                    for w in bytes.windows(3) {
                        trigs.push(pack_trigram(w[0], w[1], w[2]));
                    }
                    trigs.sort_unstable();
                    trigs.dedup();
                    TrigramPlan::Trigrams(trigs)
                } else {
                    TrigramPlan::FullScan
                }
            }
            _ => TrigramPlan::FullScan,
        },
        CompiledExpr::And(parts) => {
            let mut sub = Vec::new();
            for p in parts {
                match build_trigram_plan(p) {
                    TrigramPlan::Empty => return TrigramPlan::Empty,
                    TrigramPlan::FullScan => {}
                    other => sub.push(other),
                }
            }
            if sub.is_empty() {
                TrigramPlan::FullScan
            } else if sub.len() == 1 {
                sub.pop().unwrap()
            } else {
                TrigramPlan::And(sub)
            }
        }
        CompiledExpr::Or(parts) => {
            let mut sub = Vec::new();
            for p in parts {
                match build_trigram_plan(p) {
                    TrigramPlan::FullScan => return TrigramPlan::FullScan,
                    TrigramPlan::Empty => {}
                    other => sub.push(other),
                }
            }
            if sub.is_empty() {
                TrigramPlan::Empty
            } else if sub.len() == 1 {
                sub.pop().unwrap()
            } else {
                TrigramPlan::Or(sub)
            }
        }
    }
}

#[inline]
fn byte_rarity_rank(b: u8) -> u8 {
    match b {
        b'z' | b'q' | b'x' | b'j' => 1,
        b'k' | b'v' | b'b' | b'w' | b'y' => 2,
        b'0'..=b'9' => 3,
        b'_' | b'-' | b'.' | b'$' | b'@' => 4,
        b'g' | b'p' | b'f' | b'h' | b'm' | b'u' | b'c' | b'd' | b'l' => 5,
        b'r' | b's' | b'n' | b'i' | b'o' | b't' | b'a' | b'e' => 6,
        _ => 0,
    }
}

pub fn scan_block_substr(
    block: &[u8],
    needle_lower: &str,
    is_ascii: bool,
    out_local_ids: &mut Vec<u16>,
) {
    out_local_ids.clear();
    if needle_lower.is_empty() || block.is_empty() {
        return;
    }
    let needle = needle_lower.as_bytes();
    let nlen = needle.len();

    if is_ascii {
        let mut rare_idx = 0usize;
        let mut best_rank = byte_rarity_rank(needle[0]);
        for (idx, &b) in needle.iter().enumerate().skip(1) {
            let r = byte_rarity_rank(b);
            if r < best_rank {
                best_rank = r;
                rare_idx = idx;
            }
        }
        let rare_l = needle[rare_idx];
        let rare_u = rare_l.to_ascii_uppercase();
        let same_case = rare_l == rare_u;

        let mut search_pos = rare_idx;
        let mut zero_cursor = 0usize;
        let mut local_idx = 0usize;

        while search_pos < block.len() {
            let rel = if same_case {
                memchr::memchr(rare_l, &block[search_pos..])
            } else {
                memchr::memchr2(rare_l, rare_u, &block[search_pos..])
            };
            let Some(off) = rel else { break };
            let hit_pos = search_pos + off;
            let start = hit_pos - rare_idx;
            if start + nlen <= block.len() {
                let cand = &block[start..start + nlen];
                if !cand.contains(&0) && cand.eq_ignore_ascii_case(needle) {
                    if start > zero_cursor {
                        local_idx = local_idx.saturating_add(
                            memchr::memchr_iter(0, &block[zero_cursor..start]).count(),
                        );
                    }
                    if local_idx >= crate::format::BLOCK_SIZE {
                        break;
                    }
                    out_local_ids.push(local_idx as u16);
                    if let Some(z_rel) = memchr::memchr(0, &block[start + nlen..]) {
                        let next_entry_start = start + nlen + z_rel + 1;
                        local_idx += 1;
                        zero_cursor = next_entry_start;
                        search_pos = next_entry_start + rare_idx;
                        continue;
                    } else {
                        break;
                    }
                }
            }
            search_pos = hit_pos + 1;
        }
    } else {
        let finder = memchr::memmem::Finder::new(needle);
        let mut search_pos = 0usize;
        let mut zero_cursor = 0usize;
        let mut local_idx = 0usize;
        while search_pos + nlen <= block.len() {
            let Some(off) = finder.find(&block[search_pos..]) else {
                break;
            };
            let start = search_pos + off;
            if start > zero_cursor {
                local_idx = local_idx.saturating_add(
                    memchr::memchr_iter(0, &block[zero_cursor..start]).count(),
                );
            }
            if local_idx >= crate::format::BLOCK_SIZE {
                break;
            }
            out_local_ids.push(local_idx as u16);
            if let Some(z_rel) = memchr::memchr(0, &block[start + nlen..]) {
                let next_entry_start = start + nlen + z_rel + 1;
                local_idx += 1;
                zero_cursor = next_entry_start;
                search_pos = next_entry_start;
            } else {
                break;
            }
        }
    }
}

#[inline]
fn equals_full_name(haystack: &[u8], needle: &[u8], match_case: bool) -> bool {
    if match_case {
        haystack == needle
    } else if haystack.is_ascii() && needle.is_ascii() {
        haystack.eq_ignore_ascii_case(needle)
    } else {
        let hs = String::from_utf8_lossy(haystack);
        let ns = String::from_utf8_lossy(needle);
        hs.to_lowercase() == ns.to_lowercase()
    }
}

#[inline]
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn contains_whole_word(haystack: &[u8], needle: &[u8], match_case: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.len() < needle.len() {
        return false;
    }
    for i in 0..=haystack.len() - needle.len() {
        let eq = if match_case {
            &haystack[i..i + needle.len()] == needle
        } else {
            haystack[i..i + needle.len()].eq_ignore_ascii_case(needle)
        };
        if eq {
            let left_ok = i == 0 || !is_word_byte(haystack[i - 1]);
            let right_ok =
                i + needle.len() == haystack.len() || !is_word_byte(haystack[i + needle.len()]);
            if left_ok && right_ok {
                return true;
            }
        }
    }
    false
}

#[inline]
pub fn eval_entry(
    expr: &CompiledExpr,
    name: &[u8],
    parent_and_flags: u32,
    ext_id: u16,
    size_val: Option<u64>,
    mtime_sec: u32,
) -> bool {
    eval_entry_with_dir(
        expr,
        name,
        parent_and_flags,
        ext_id,
        size_val,
        mtime_sec,
        &mut |_, out| out.clear(),
    )
}

#[inline]
pub fn eval_entry_with_dir<F>(
    expr: &CompiledExpr,
    name: &[u8],
    parent_and_flags: u32,
    ext_id: u16,
    size_val: Option<u64>,
    mtime_sec: u32,
    dir_lookup: &mut F,
) -> bool
where
    F: FnMut(u32, &mut String),
{
    match expr {
        CompiledExpr::All => true,
        CompiledExpr::Not(inner) => !eval_entry_with_dir(
            inner,
            name,
            parent_and_flags,
            ext_id,
            size_val,
            mtime_sec,
            dir_lookup,
        ),
        CompiledExpr::And(parts) => parts.iter().all(|p| {
            eval_entry_with_dir(
                p,
                name,
                parent_and_flags,
                ext_id,
                size_val,
                mtime_sec,
                dir_lookup,
            )
        }),
        CompiledExpr::Or(parts) => parts.iter().any(|p| {
            eval_entry_with_dir(
                p,
                name,
                parent_and_flags,
                ext_id,
                size_val,
                mtime_sec,
                dir_lookup,
            )
        }),
        CompiledExpr::Pred(pred) => match pred {
            CompiledPred::Never => false,
            CompiledPred::FileOnly => (parent_and_flags & FLAG_IS_DIR) == 0,
            CompiledPred::FolderOnly => (parent_and_flags & FLAG_IS_DIR) != 0,
            CompiledPred::ExtIds { ids } => ext_id != 0 && ids.contains(&ext_id),
            CompiledPred::PathMask { bitset } => {
                let p = (parent_and_flags & PARENT_MASK) as usize;
                let w = p >> 6;
                w < bitset.len() && ((bitset[w] >> (p & 63)) & 1) != 0
            }
            CompiledPred::ParentDirIds { ids } => {
                let pid = parent_and_flags & PARENT_MASK;
                pid != PARENT_MASK && ids.contains(&pid)
            }
            CompiledPred::PathExact { needle, match_case } => {
                let pid = parent_and_flags & PARENT_MASK;
                let mut full = String::with_capacity(260);
                if pid != PARENT_MASK {
                    dir_lookup(pid, &mut full);
                }
                if !full.is_empty() {
                    full.push('\\');
                }
                full.push_str(&String::from_utf8_lossy(name));
                if *match_case {
                    full.contains(needle.as_str())
                } else {
                    full.to_lowercase().contains(needle.as_str())
                }
            }
            CompiledPred::Wildcard {
                raw,
                lower,
                is_ascii,
                match_case,
                match_path,
            } => {
                if *match_path {
                    let pid = parent_and_flags & PARENT_MASK;
                    let mut full = String::with_capacity(260);
                    if pid != PARENT_MASK {
                        dir_lookup(pid, &mut full);
                    }
                    if !full.is_empty() {
                        full.push('\\');
                    }
                    full.push_str(&String::from_utf8_lossy(name));
                    wildcard_match(raw, lower, &full, *match_case)
                } else if *is_ascii && (parent_and_flags & FLAG_NON_ASCII) == 0 {
                    let pat = if *match_case {
                        raw.as_bytes()
                    } else {
                        lower.as_bytes()
                    };
                    wildcard_match_bytes(pat, name, *match_case)
                } else {
                    let s = String::from_utf8_lossy(name);
                    wildcard_match(raw, lower, &s, *match_case)
                }
            }
            CompiledPred::Regex { re, match_path } => {
                if *match_path {
                    let pid = parent_and_flags & PARENT_MASK;
                    let mut full = String::with_capacity(260);
                    if pid != PARENT_MASK {
                        dir_lookup(pid, &mut full);
                    }
                    if !full.is_empty() {
                        full.push('\\');
                    }
                    full.push_str(&String::from_utf8_lossy(name));
                    re.is_match(&full)
                } else {
                    let s = String::from_utf8_lossy(name);
                    re.is_match(&s)
                }
            }
            CompiledPred::SizeRange { min, max } => {
                let Some(sz) = size_val else { return false };
                min.is_none_or(|m| sz >= m) && max.is_none_or(|m| sz <= m)
            }
            CompiledPred::ModifiedRange { min_sec, max_sec } => {
                if mtime_sec == 0 {
                    return false;
                }
                min_sec.is_none_or(|m| mtime_sec >= m) && max_sec.is_none_or(|m| mtime_sec <= m)
            }
            CompiledPred::Text {
                raw,
                lower,
                is_ascii,
                match_case,
                whole_mode,
                match_path,
                pinyin,
                dir_bitset,
            } => {
                if *match_path {
                    if let Some(bs) = dir_bitset {
                        let p = (parent_and_flags & PARENT_MASK) as usize;
                        let w = p >> 6;
                        if w < bs.len() && ((bs[w] >> (p & 63)) & 1) != 0 {
                            return true;
                        }
                    } else {
                        let pid = parent_and_flags & PARENT_MASK;
                        let mut dir_s = String::with_capacity(260);
                        if pid != PARENT_MASK {
                            dir_lookup(pid, &mut dir_s);
                        }
                        if !dir_s.is_empty() {
                            dir_s.push('\\');
                        }
                        dir_s.push_str(&String::from_utf8_lossy(name));
                        match *whole_mode {
                            WholeMatchMode::FullName => {
                                let target = if *match_case {
                                    raw.as_bytes()
                                } else {
                                    lower.as_bytes()
                                };
                                return equals_full_name(dir_s.as_bytes(), target, *match_case);
                            }
                            WholeMatchMode::Word => {
                                let target = if *match_case {
                                    raw.as_bytes()
                                } else {
                                    lower.as_bytes()
                                };
                                return contains_whole_word(dir_s.as_bytes(), target, *match_case);
                            }
                            WholeMatchMode::Off => {
                                if *match_case {
                                    return dir_s.contains(raw.as_str());
                                } else if dir_s.to_lowercase().contains(lower.as_str()) {
                                    return true;
                                } else if *pinyin && !dir_s.is_ascii() {
                                    return crate::pinyin::matches_pinyin(&dir_s, lower.as_str());
                                } else {
                                    return false;
                                }
                            }
                        }
                    }
                }
                match *whole_mode {
                    WholeMatchMode::FullName => {
                        let needle = if *match_case {
                            raw.as_bytes()
                        } else {
                            lower.as_bytes()
                        };
                        equals_full_name(name, needle, *match_case)
                    }
                    WholeMatchMode::Word => {
                        if *is_ascii {
                            let needle = if *match_case {
                                raw.as_bytes()
                            } else {
                                lower.as_bytes()
                            };
                            contains_whole_word(name, needle, *match_case)
                        } else {
                            let s = String::from_utf8_lossy(name);
                            let hay = if *match_case { s.as_ref() } else { &s.to_lowercase() };
                            let pat = if *match_case { raw.as_str() } else { lower.as_str() };
                            contains_whole_word(hay.as_bytes(), pat.as_bytes(), true)
                        }
                    }
                    WholeMatchMode::Off => {
                        if *match_case {
                            memchr::memmem::find(name, raw.as_bytes()).is_some()
                        } else if *is_ascii {
                            if contains_ascii_ci(name, lower.as_bytes()) {
                                true
                            } else if *pinyin && (parent_and_flags & FLAG_NON_ASCII) != 0 {
                                let s = std::str::from_utf8(name).unwrap_or("");
                                crate::pinyin::matches_pinyin(s, lower.as_str())
                            } else {
                                false
                            }
                        } else if (parent_and_flags & FLAG_NON_ASCII) == 0 {
                            false
                        } else {
                            let s = std::str::from_utf8(name).unwrap_or("");
                            s.to_lowercase().contains(lower.as_str())
                                || (*pinyin && crate::pinyin::matches_pinyin(s, lower.as_str()))
                        }
                    }
                }
            }
        },
    }
}

/// Evaluates `opts` directly against a single full path string (used by GUI Run History
/// to pick the highest `run_count` item matching the active query).
pub fn matches_path_query(
    opts: &SearchOptions,
    full_path: &str,
    is_dir: bool,
    size: Option<u64>,
    mtime_sec: u32,
) -> bool {
    matches_path_query_lazy(opts, full_path, || Some((is_dir, size, mtime_sec)))
}

/// Evaluates `opts` against `full_path`, invoking `meta_fn` at most once and ONLY when
/// non-metadata predicates already pass and a metadata predicate needs it.
pub fn matches_path_query_lazy<F>(
    opts: &SearchOptions,
    full_path: &str,
    mut meta_fn: F,
) -> bool
where
    F: FnMut() -> Option<(bool, Option<u64>, u32)>,
{
    let expr = parse_query_with_opts(&opts.query, opts);
    let trimmed = full_path.trim_end_matches('\\');
    let name = match trimmed.rfind('\\') {
        Some(pos) => &trimmed[pos + 1..],
        None => trimmed,
    };
    let mut cached_meta: Option<Option<(bool, Option<u64>, u32)>> = None;
    let mut get_meta = || -> Option<(bool, Option<u64>, u32)> {
        if let Some(m) = cached_meta {
            m
        } else {
            let m = meta_fn();
            cached_meta = Some(m);
            m
        }
    };
    eval_expr_on_path_lazy(&expr, name, trimmed, &mut get_meta, opts)
}

#[derive(Clone, Debug)]
pub struct CompiledPathMatcher {
    expr: Expr,
    opts: SearchOptions,
}

impl CompiledPathMatcher {
    pub fn from_opts(opts: &SearchOptions) -> Self {
        Self {
            expr: parse_query_with_opts(&opts.query, opts),
            opts: opts.clone(),
        }
    }

    pub fn matches(&self, full_path: &str, is_dir: bool, size: Option<u64>, mtime_sec: u32) -> bool {
        let trimmed = full_path.trim_end_matches('\\');
        let name = match trimmed.rfind('\\') {
            Some(pos) => &trimmed[pos + 1..],
            None => trimmed,
        };
        let mut get_meta = || Some((is_dir, size, mtime_sec));
        eval_expr_on_path_lazy(&self.expr, name, trimmed, &mut get_meta, &self.opts)
    }

    pub fn has_meta_filter(&self) -> bool {
        expr_contains_size_or_date(&self.expr)
    }

    /// Conservative path-only prefilter: returns `false` only when `full_path`
    /// definitely cannot match regardless of entry metadata (`is_dir`, `size`, `mtime_sec`).
    pub fn may_match_path_without_meta(&self, full_path: &str) -> bool {
        let trimmed = full_path.trim_end_matches('\\');
        let name = match trimmed.rfind('\\') {
            Some(pos) => &trimmed[pos + 1..],
            None => trimmed,
        };
        eval_expr_may_match_without_meta(&self.expr, name, trimmed, &self.opts)
    }
}

fn eval_expr_may_match_without_meta(
    expr: &Expr,
    name: &str,
    full_path: &str,
    opts: &SearchOptions,
) -> bool {
    match expr {
        Expr::All => true,
        Expr::Never => false,
        Expr::And(parts) => {
            let norm_parts;
            let eff_parts: &[Expr] = if opts.whole_mode() == WholeMatchMode::FullName {
                if let Some(p) = coalesce_and_for_full_name(parts) {
                    norm_parts = p;
                    &norm_parts
                } else {
                    parts
                }
            } else {
                parts
            };
            eff_parts
                .iter()
                .all(|p| eval_expr_may_match_without_meta(p, name, full_path, opts))
        }
        Expr::Or(parts) => parts
            .iter()
            .any(|p| eval_expr_may_match_without_meta(p, name, full_path, opts)),
        Expr::Not(inner) => {
            if expr_needs_meta(inner) {
                true
            } else {
                !eval_expr_may_match_without_meta(inner, name, full_path, opts)
            }
        }
        Expr::Ext(exts) => {
            let Some(dot) = name.rfind('.') else {
                return false;
            };
            if dot == 0 || dot + 1 >= name.len() {
                return false;
            }
            let ext = name[dot + 1..].to_ascii_lowercase();
            exts.iter().any(|e| e == &ext)
        }
        Expr::FileOnly | Expr::FolderOnly | Expr::SizeRange { .. } | Expr::ModifiedRange { .. } => {
            true
        }
        Expr::ParentDir { .. }
        | Expr::PathText { .. }
        | Expr::Wildcard { .. }
        | Expr::Regex { .. }
        | Expr::Text { .. } => {
            let mut no_meta = || None;
            eval_expr_on_path_lazy(expr, name, full_path, &mut no_meta, opts)
        }
    }
}

fn expr_contains_size_or_date(expr: &Expr) -> bool {
    match expr {
        Expr::SizeRange { .. } | Expr::ModifiedRange { .. } => true,
        Expr::And(parts) | Expr::Or(parts) => parts.iter().any(expr_contains_size_or_date),
        Expr::Not(inner) => expr_contains_size_or_date(inner),
        _ => false,
    }
}

fn expr_needs_meta(expr: &Expr) -> bool {
    match expr {
        Expr::FileOnly
        | Expr::FolderOnly
        | Expr::Ext(_)
        | Expr::SizeRange { .. }
        | Expr::ModifiedRange { .. } => true,
        Expr::And(parts) | Expr::Or(parts) => parts.iter().any(expr_needs_meta),
        Expr::Not(inner) => expr_needs_meta(inner),
        Expr::All
        | Expr::Never
        | Expr::Text { .. }
        | Expr::PathText { .. }
        | Expr::ParentDir { .. }
        | Expr::Wildcard { .. }
        | Expr::Regex { .. } => false,
    }
}

fn eval_expr_on_path_lazy<G>(
    expr: &Expr,
    name: &str,
    full_path: &str,
    get_meta: &mut G,
    opts: &SearchOptions,
) -> bool
where
    G: FnMut() -> Option<(bool, Option<u64>, u32)>,
{
    match expr {
        Expr::All => true,
        Expr::Never => false,
        Expr::And(parts) => {
            let norm_parts;
            let eff_parts: &[Expr] = if opts.whole_mode() == WholeMatchMode::FullName {
                if let Some(p) = coalesce_and_for_full_name(parts) {
                    norm_parts = p;
                    &norm_parts
                } else {
                    parts
                }
            } else {
                parts
            };
            eff_parts
                .iter()
                .filter(|p| !expr_needs_meta(p))
                .all(|p| eval_expr_on_path_lazy(p, name, full_path, get_meta, opts))
                && eff_parts
                    .iter()
                    .filter(|p| expr_needs_meta(p))
                    .all(|p| eval_expr_on_path_lazy(p, name, full_path, get_meta, opts))
        }
        Expr::Or(parts) => parts
            .iter()
            .any(|p| eval_expr_on_path_lazy(p, name, full_path, get_meta, opts)),
        Expr::Not(inner) => !eval_expr_on_path_lazy(inner, name, full_path, get_meta, opts),
        Expr::FileOnly => get_meta().is_some_and(|(is_dir, _, _)| !is_dir),
        Expr::FolderOnly => get_meta().is_some_and(|(is_dir, _, _)| is_dir),
        Expr::Ext(exts) => {
            let Some((is_dir, _, _)) = get_meta() else {
                return false;
            };
            if is_dir {
                return false;
            }
            let Some(dot) = name.rfind('.') else {
                return false;
            };
            if dot == 0 || dot + 1 >= name.len() {
                return false;
            }
            let ext = name[dot + 1..].to_ascii_lowercase();
            exts.iter().any(|e| e == &ext)
        }
        Expr::SizeRange { min, max } => {
            let Some((_, Some(sz), _)) = get_meta() else {
                return false;
            };
            min.is_none_or(|m| sz >= m) && max.is_none_or(|m| sz <= m)
        }
        Expr::ModifiedRange { min_sec, max_sec } => {
            let Some((_, _, mtime_sec)) = get_meta() else {
                return false;
            };
            if mtime_sec == 0 {
                return false;
            }
            min_sec.is_none_or(|m| mtime_sec >= m) && max_sec.is_none_or(|m| mtime_sec <= m)
        }
        Expr::ParentDir { raw, lower } => {
            let parent = full_path.rsplit_once('\\').map_or("", |(p, _)| p);
            if parent.is_empty() {
                false
            } else if opts.match_case {
                parent == raw
            } else if lower.is_ascii() {
                parent.eq_ignore_ascii_case(lower)
            } else {
                parent.to_lowercase() == *lower
            }
        }
        Expr::PathText { raw, lower } => {
            if opts.match_case {
                full_path.contains(raw.as_str())
            } else {
                full_path.to_lowercase().contains(lower.as_str())
            }
        }
        Expr::Wildcard {
            raw,
            lower,
            has_sep,
            ..
        } => {
            let target = if *has_sep { full_path } else { name };
            wildcard_match(raw, lower, target, opts.match_case)
        }
        Expr::Regex {
            pattern,
            match_case,
            match_path,
        } => {
            let Ok(re) = RegexBuilder::new(pattern)
                .case_insensitive(!(*match_case || opts.match_case))
                .build()
            else {
                return false;
            };
            let target = if *match_path || opts.match_path {
                full_path
            } else {
                name
            };
            re.is_match(target)
        }
        Expr::Text { raw, lower, .. } => {
            let target = if opts.match_path { full_path } else { name };
            match opts.whole_mode() {
                WholeMatchMode::FullName => {
                    let pat = if opts.match_case {
                        raw.as_bytes()
                    } else {
                        lower.as_bytes()
                    };
                    equals_full_name(target.as_bytes(), pat, opts.match_case)
                }
                WholeMatchMode::Word => {
                    let pat = if opts.match_case {
                        raw.as_bytes()
                    } else {
                        lower.as_bytes()
                    };
                    contains_whole_word(target.as_bytes(), pat, opts.match_case)
                }
                WholeMatchMode::Off => {
                    if opts.match_case {
                        target.contains(raw.as_str())
                    } else if target.to_lowercase().contains(lower.as_str()) {
                        true
                    } else if opts.pinyin && !target.is_ascii() {
                        crate::pinyin::matches_pinyin(target, lower.as_str())
                    } else {
                        false
                    }
                }
            }
        }
    }
}

fn wildcard_match_bytes(p: &[u8], t: &[u8], match_case: bool) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (usize::MAX, 0usize);
    while ti < t.len() {
        if pi < p.len() {
            let pc = p[pi];
            if pc == b'*' {
                star_p = pi;
                star_t = ti;
                pi += 1;
                continue;
            }
            let tc = t[ti];
            let eq = if match_case {
                pc == tc
            } else {
                pc.eq_ignore_ascii_case(&tc)
            };
            if pc == b'?' || eq {
                pi += 1;
                ti += 1;
                continue;
            }
        }
        if star_p != usize::MAX {
            pi = star_p + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn wildcard_match_chars(p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (usize::MAX, 0usize);
    while ti < t.len() {
        if pi < p.len() {
            let pc = p[pi];
            if pc == '*' {
                star_p = pi;
                star_t = ti;
                pi += 1;
                continue;
            }
            if pc == '?' || pc == t[ti] {
                pi += 1;
                ti += 1;
                continue;
            }
        }
        if star_p != usize::MAX {
            pi = star_p + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn wildcard_match(pat_raw: &str, pat_lower: &str, text: &str, match_case: bool) -> bool {
    let pat = if match_case { pat_raw } else { pat_lower };
    if pat.is_ascii() && text.is_ascii() {
        return wildcard_match_bytes(pat.as_bytes(), text.as_bytes(), match_case);
    }
    let hay_lower;
    let hay = if match_case {
        text
    } else {
        hay_lower = text.to_lowercase();
        hay_lower.as_str()
    };
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = hay.chars().collect();
    wildcard_match_chars(&p, &t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_path_query_basics() {
        let base = SearchOptions::default();
        assert!(matches_path_query(
            &SearchOptions {
                query: "ext:v !old".into(),
                ..base.clone()
            },
            r"C:\Projects\fpga_top.v",
            false,
            Some(1024),
            1000
        ));
        assert!(!matches_path_query(
            &SearchOptions {
                query: "ext:v !old".into(),
                ..base.clone()
            },
            r"C:\Projects\old_fpga.v",
            false,
            Some(1024),
            1000
        ));
        assert!(matches_path_query(
            &SearchOptions {
                query: "folder: fpga".into(),
                ..base.clone()
            },
            r"D:\FPGA_Work",
            true,
            None,
            1000
        ));
        assert!(matches_path_query(
            &SearchOptions {
                query: "Specs".into(),
                match_path: true,
                ..base.clone()
            },
            r"D:\Specs\arch.pdf",
            false,
            Some(500),
            1000
        ));
        assert!(!matches_path_query(
            &SearchOptions {
                query: "FpgaTop".into(),
                match_case: true,
                ..base.clone()
            },
            r"C:\Projects\fpgatop.v",
            false,
            Some(10),
            1000
        ));
        assert!(matches_path_query(
            &SearchOptions {
                query: "fpga wd".into(),
                pinyin: true,
                ..base
            },
            r"D:\Docs\FPGA设计文档.pdf",
            false,
            Some(1024),
            1000
        ));
    }

    #[test]
    fn whole_word_and_full_name_modes() {
        let base = SearchOptions::default();

        // Word mode matches token boundaries, not substrings
        let word_opts = SearchOptions {
            query: "main".into(),
            whole_word: true,
            ..base.clone()
        };
        assert!(matches_path_query(&word_opts, r"C:\src\main.rs", false, Some(10), 100));
        assert!(!matches_path_query(&word_opts, r"C:\src\domain.rs", false, Some(10), 100));
        assert!(!matches_path_query(&word_opts, r"C:\src\main_test.rs", false, Some(10), 100));

        // FullName (whole2) requires entire filename match (case-insensitive by default)
        let full_opts = SearchOptions {
            query: "main.rs".into(),
            whole_name: true,
            ..base.clone()
        };
        assert!(matches_path_query(&full_opts, r"C:\src\MAIN.rs", false, Some(10), 100));
        assert!(!matches_path_query(&full_opts, r"C:\src\main.rs.bak", false, Some(10), 100));
        assert!(!matches_path_query(&full_opts, r"C:\src\test_main.rs", false, Some(10), 100));

        // Unquoted multi-word + modifier (`folder: Program Files`) joins text tokens cleanly
        let space_full = SearchOptions {
            query: "folder: Program Files".into(),
            whole_name: true,
            ..base.clone()
        };
        assert!(matches_path_query(&space_full, r"C:\Program Files", true, None, 100));
        assert!(!matches_path_query(&space_full, r"C:\Program Files (x86)", true, None, 100));
        assert!(!matches_path_query(&space_full, r"C:\Program Files", false, Some(10), 100));

        // OR (`|`) preserves separate full-name alternatives
        let or_full = SearchOptions {
            query: "lib.rs | main.rs".into(),
            whole_name: true,
            ..base
        };
        assert!(matches_path_query(&or_full, r"D:\a\main.rs", false, Some(1), 100));
        assert!(matches_path_query(&or_full, r"D:\a\lib.rs", false, Some(1), 100));
        assert!(!matches_path_query(&or_full, r"D:\a\lib.rs.orig", false, Some(1), 100));
    }

    #[test]
    fn wildcard_matching_and_trigram_plan() {
        let base = SearchOptions::default();

        // Extension wildcard matches ASCII and CJK filenames cleanly
        let docx = SearchOptions {
            query: "*.docx".into(),
            ..base.clone()
        };
        assert!(matches_path_query(&docx, r"D:\docs\姜奇华-9万.docx", false, Some(10), 100));
        assert!(matches_path_query(&docx, r"D:\docs\REPORT.DOCX", false, Some(10), 100));
        assert!(!matches_path_query(&docx, r"D:\docs\report.doc", false, Some(10), 100));
        assert!(!matches_path_query(&docx, r"D:\docs\docx.txt", false, Some(10), 100));

        // Question-mark wildcard counts Unicode scalar chars (not UTF-8 bytes)
        let q1 = SearchOptions {
            query: "?.docx".into(),
            ..base.clone()
        };
        assert!(matches_path_query(&q1, r"D:\中.docx", false, Some(10), 100));
        assert!(matches_path_query(&q1, r"D:\a.docx", false, Some(10), 100));
        assert!(!matches_path_query(&q1, r"D:\ab.docx", false, Some(10), 100));

        // Middle wildcard and path wildcard
        let mid = SearchOptions {
            query: "foo*bar.rs".into(),
            ..base.clone()
        };
        assert!(matches_path_query(&mid, r"C:\src\foo_123_bar.rs", false, Some(10), 100));
        assert!(!matches_path_query(&mid, r"C:\src\foobar.rs.bak", false, Some(10), 100));

        let rel_path = SearchOptions {
            query: r"docs\*.docx".into(),
            ..base.clone()
        };
        assert!(matches_path_query(&rel_path, r"D:\work\docs\spec.docx", false, Some(10), 100));
        assert!(!matches_path_query(&rel_path, r"D:\work\other\spec.docx", false, Some(10), 100));

        // Trigram plan extracts literal segment ".docx" from "*.docx"
        let dirs = crate::DirTable {
            dir_parent: Vec::new(),
            dir_name_offsets: vec![0],
            dir_name_bytes: Vec::new(),
            dir_sizes: Vec::new(),
        };
        let exts = crate::ExtTable {
            offsets: vec![0],
            bytes: Vec::new(),
        };
        let expr = parse_query_with_opts("*.docx", &docx);
        let compiled = compile_expr_with_opts(&expr, &dirs, &exts, &docx);
        assert!(expr_needs_name_bytes(&compiled));
        match build_trigram_plan(&compiled) {
            TrigramPlan::Trigrams(t) => assert!(!t.is_empty()),
            other => panic!("expected Trigrams plan for *.docx, got {other:?}"),
        }
    }

    #[test]
    fn search_p1_options_precedence_literal_ops_wildcards_and_slashes() {
        let base = SearchOptions::default();

        // 1. Operator precedence: AND > OR (default) vs OR > AND
        let and_gt_or = SearchOptions {
            query: "alpha | beta gamma".into(),
            or_precedence: false,
            ..base.clone()
        };
        assert!(matches_path_query(&and_gt_or, r"D:\alpha_only.txt", false, Some(1), 100));
        assert!(!matches_path_query(&and_gt_or, r"D:\beta_only.txt", false, Some(1), 100));

        let or_gt_and = SearchOptions {
            query: "alpha | beta gamma".into(),
            or_precedence: true,
            ..base.clone()
        };
        assert!(!matches_path_query(&or_gt_and, r"D:\alpha_only.txt", false, Some(1), 100));
        assert!(matches_path_query(&or_gt_and, r"D:\alpha_gamma.txt", false, Some(1), 100));
        assert!(matches_path_query(&or_gt_and, r"D:\beta_gamma.txt", false, Some(1), 100));

        // 2. Literal operators: OR / NOT / AND
        let lit_off = SearchOptions {
            query: "alpha OR beta".into(),
            allow_literal_operators: false,
            ..base.clone()
        };
        assert!(!matches_path_query(&lit_off, r"D:\alpha.txt", false, Some(1), 100));

        let lit_on = SearchOptions {
            query: "alpha OR beta NOT old".into(),
            allow_literal_operators: true,
            ..base.clone()
        };
        assert!(matches_path_query(&lit_on, r"D:\alpha.txt", false, Some(1), 100));
        assert!(!matches_path_query(&lit_on, r"D:\beta_old.txt", false, Some(1), 100));

        // 3. Match whole filename when using wildcards vs substring wildcard matching
        let wc_whole = SearchOptions {
            query: "foo*bar".into(),
            match_whole_filename_wildcards: true,
            ..base.clone()
        };
        assert!(!matches_path_query(&wc_whole, r"D:\pre_foo_1_bar_suf.txt", false, Some(1), 100));

        let wc_sub = SearchOptions {
            query: "foo*bar".into(),
            match_whole_filename_wildcards: false,
            ..base.clone()
        };
        assert!(matches_path_query(&wc_sub, r"D:\pre_foo_1_bar_suf.txt", false, Some(1), 100));

        // 4. Replace forward slashes with backslashes
        let slash_on = SearchOptions {
            query: "docs/spec".into(),
            replace_forward_slashes: true,
            ..base.clone()
        };
        assert!(matches_path_query(&slash_on, r"D:\work\docs\spec.pdf", false, Some(1), 100));

        let slash_off = SearchOptions {
            query: "docs/spec".into(),
            replace_forward_slashes: false,
            ..base
        };
        assert!(!matches_path_query(&slash_off, r"D:\work\docs\spec.pdf", false, Some(1), 100));
    }

    #[test]
    fn natural_date_filters_before_after_and_quotes() {
        use crate::builder::{IndexBuilder, RawInputEntry};
        use crate::date_query::days_from_civil;
        use crate::engine::{HybridEngine, StorageMode};

        // 2026-11-30 11:30:00 +08:00 (Monday)
        let d_today = days_from_civil(2026, 11, 30).unwrap();
        let d_yest = days_from_civil(2026, 11, 29).unwrap();
        let d_oct25 = days_from_civil(2026, 10, 25).unwrap();
        let d_lw = days_from_civil(2026, 11, 24).unwrap(); // Tuesday of last week (Mon Nov 23..Sun Nov 29)
        let tz = 8 * 3600i64;
        let now_sec = (d_today * 86_400 + 3 * 3600 + 30 * 60) as u32;
        let m_today = (d_today * 86_400 - tz + 10 * 3600) as u32;
        let m_yest = (d_yest * 86_400 - tz + 18 * 3600) as u32;
        let m_oct25 = (d_oct25 * 86_400 - tz + 12 * 3600) as u32;
        let m_lw = (d_lw * 86_400 - tz + 9 * 3600) as u32;

        let base = SearchOptions {
            now_unix_sec: Some(now_sec),
            tz_offset_sec: Some(tz as i32),
            ..Default::default()
        };

        // Prefix & suffix order independence: yesterday *.MP4 == *.MP4 yesterday
        for q in ["yesterday *.MP4", "*.MP4 yesterday", "昨天 *.MP4", "zuotian *.MP4"] {
            let opts = SearchOptions { query: q.into(), ..base.clone() };
            assert!(matches_path_query(&opts, r"D:\vid\clip.MP4", false, Some(10), m_yest), "{q}");
            assert!(!matches_path_query(&opts, r"D:\vid\clip.MP4", false, Some(10), m_today), "{q}");
            assert!(!matches_path_query(&opts, r"D:\vid\clip.mkv", false, Some(10), m_yest), "{q}");
        }

        // 10/25 *.c & 10月25 *.c & *.c 10月25 + replace_forward_slashes=true still works!
        for q in ["10/25 *.c", "*.c 10/25", "10月25 *.c", "*.c 10月25日", "dm:10-25 *.c"] {
            let opts = SearchOptions { query: q.into(), ..base.clone() };
            assert!(matches_path_query(&opts, r"D:\src\main.c", false, Some(10), m_oct25), "{q}");
            assert!(!matches_path_query(&opts, r"D:\src\main.c", false, Some(10), m_yest), "{q}");
            assert!(!matches_path_query(&opts, r"D:\src\main.h", false, Some(10), m_oct25), "{q}");
        }

        // Last week & multi-word Chinese/English & Pinyin
        for q in ["上周 *.c", "shangzhou *.c", "last week *.c"] {
            let opts = SearchOptions { query: q.into(), ..base.clone() };
            assert!(matches_path_query(&opts, r"D:\src\a.c", false, Some(1), m_lw), "{q}");
            assert!(matches_path_query(&opts, r"D:\src\a.c", false, Some(1), m_yest), "{q}");
            assert!(!matches_path_query(&opts, r"D:\src\a.c", false, Some(1), m_today), "{q}");
            assert!(!matches_path_query(&opts, r"D:\src\a.c", false, Some(1), m_oct25), "{q}");
        }

        // Ranges & comparators
        let rng = SearchOptions { query: "10/20..10/30 *.c".into(), ..base.clone() };
        assert!(matches_path_query(&rng, r"D:\src\a.c", false, Some(1), m_oct25));
        assert!(!matches_path_query(&rng, r"D:\src\a.c", false, Some(1), m_yest));

        let gt = SearchOptions { query: ">yesterday *.MP4".into(), ..base.clone() };
        assert!(matches_path_query(&gt, r"D:\vid\a.MP4", false, Some(1), m_today));
        assert!(!matches_path_query(&gt, r"D:\vid\a.MP4", false, Some(1), m_yest));

        // Quoted literal escape: "yesterday" matches literal filename even if mtime != yesterday
        let quoted = SearchOptions { query: "\"yesterday\"".into(), ..base.clone() };
        assert!(matches_path_query(&quoted, r"D:\notes\yesterday_todo.txt", false, Some(1), m_oct25));
        assert!(!matches_path_query(&quoted, r"D:\notes\clip.MP4", false, Some(1), m_yest));

        // HybridEngine end-to-end check with block-level mtime pruning
        let tmp = std::env::temp_dir().join("lighthing_date_query_test.lthg");
        let _ = std::fs::remove_file(&tmp);
        let entries = vec![
            RawInputEntry {
                full_path: r"D:\vid\a.MP4".into(),
                is_dir: false,
                size: Some(100),
                mtime_sec: m_yest,
            },
            RawInputEntry {
                full_path: r"D:\vid\b.MP4".into(),
                is_dir: false,
                size: Some(100),
                mtime_sec: m_today,
            },
            RawInputEntry {
                full_path: r"D:\src\foo.c".into(),
                is_dir: false,
                size: Some(50),
                mtime_sec: m_oct25,
            },
        ];
        IndexBuilder::build(entries, &tmp).unwrap();
        let eng = HybridEngine::open(&tmp, StorageMode::InMemory).unwrap();
        let r1 = eng.search(&SearchOptions { query: "yesterday *.MP4".into(), ..base.clone() }, None);
        assert_eq!(r1.hits.len(), 1);
        assert_eq!(r1.hits[0].name, "a.MP4");
        let r2 = eng.search(&SearchOptions { query: "10月25 *.c".into(), ..base.clone() }, None);
        assert_eq!(r2.hits.len(), 1);
        assert_eq!(r2.hits[0].name, "foo.c");
        drop(eng);
        let _ = std::fs::remove_file(&tmp);

        // Disabling `natural_date_keywords` treats bare date words/patterns as literal text/path,
        // while explicit prefixed modifiers (`dm:`, `日期:`) still filter by date.
        let off = SearchOptions {
            natural_date_keywords: false,
            ..base
        };
        let off_yest = SearchOptions { query: "yesterday".into(), ..off.clone() };
        assert!(matches_path_query(&off_yest, r"D:\notes\yesterday_todo.txt", false, Some(1), m_oct25));
        assert!(!matches_path_query(&off_yest, r"D:\vid\clip.MP4", false, Some(1), m_yest));

        let off_md = SearchOptions { query: "10/25 *.c".into(), ..off.clone() };
        assert!(matches_path_query(&off_md, r"D:\logs\10\25\a.c", false, Some(1), m_today));
        assert!(!matches_path_query(&off_md, r"D:\src\a.c", false, Some(1), m_oct25));

        let off_mw = SearchOptions { query: "last week".into(), ..off.clone() };
        assert!(matches_path_query(&off_mw, r"D:\docs\last_week_notes.txt", false, Some(1), m_oct25));

        let off_pref = SearchOptions { query: "dm:yesterday *.MP4".into(), ..off.clone() };
        assert!(matches_path_query(&off_pref, r"D:\vid\a.MP4", false, Some(1), m_yest));
        assert!(!matches_path_query(&off_pref, r"D:\vid\a.MP4", false, Some(1), m_today));

        let off_pref_zh = SearchOptions { query: "日期:10月25 *.c".into(), ..off };
        assert!(matches_path_query(&off_pref_zh, r"D:\src\a.c", false, Some(1), m_oct25));
        assert!(!matches_path_query(&off_pref_zh, r"D:\src\a.c", false, Some(1), m_yest));
    }

    #[test]
    fn deep_nesting_and_malformed_block_scan_safety() {
        let mut deep_parens = "(".repeat(256);
        deep_parens.push_str("foo");
        deep_parens.push_str(&")".repeat(256));
        let mut deep_not = "!".repeat(256);
        deep_not.push_str("bar");

        let opts = SearchOptions::default();
        let _ = parse_query_with_opts(&deep_parens, &opts);
        let _ = parse_query_with_opts(&deep_not, &opts);

        // Malformed/truncated block without trailing NUL and > BLOCK_SIZE zeros must not panic
        let mut giant_block = vec![b'\0'; crate::format::BLOCK_SIZE + 16];
        giant_block[0..3].copy_from_slice(b"abc");
        giant_block.extend_from_slice(b"abc_no_nul_tail");
        let mut out_ids = Vec::new();
        scan_block_substr(&giant_block, "abc", true, &mut out_ids);
        assert_eq!(out_ids, vec![0]);
    }

    #[test]
    fn parent_dir_query_direct_children_quotes_and_engine_overlay() {
        use crate::builder::{IndexBuilder, RawInputEntry};
        use crate::engine::{HybridEngine, StorageMode};
        use crate::overlay::DeltaOverlay;

        let base = SearchOptions::default();

        // Direct children match; nested children & the folder itself do NOT match
        for q in [
            r"parent:D:\Videos",
            r#"parent:"D:\Videos""#,
            r#"parent:"D:\Videos\""#,
            r"parent:D:/Videos",
        ] {
            let opts = SearchOptions { query: q.into(), ..base.clone() };
            assert!(matches_path_query(&opts, r"D:\Videos\clip.mp4", false, Some(10), 100), "{q}");
            assert!(matches_path_query(&opts, r"D:\Videos\sub", true, None, 100), "{q}");
            assert!(!matches_path_query(&opts, r"D:\Videos", true, None, 100), "{q}");
            assert!(!matches_path_query(&opts, r"D:\Videos\sub\nested.mp4", false, Some(10), 100), "{q}");
            assert!(!matches_path_query(&opts, r"D:\Videos2\other.mp4", false, Some(10), 100), "{q}");
        }

        // Quoted path with spaces & parentheses
        let q_space = SearchOptions {
            query: r#"parent:"D:\My Videos\Sub (1)""#.into(),
            ..base.clone()
        };
        assert!(matches_path_query(&q_space, r"D:\My Videos\Sub (1)\a.mp4", false, Some(10), 100));
        assert!(!matches_path_query(&q_space, r"D:\My Videos\Sub (1)\deep\b.mp4", false, Some(10), 100));

        // Drive root C:\ and C:
        for q in [r"parent:C:\", r"parent:C:", r#"parent:"C:\""#] {
            let opts = SearchOptions { query: q.into(), ..base.clone() };
            assert!(matches_path_query(&opts, r"C:\pagefile.sys", false, Some(10), 100), "{q}");
            assert!(!matches_path_query(&opts, r"C:\Windows\a.dll", false, Some(10), 100), "{q}");
        }

        // Combined with filename/ext filter
        let q_combo = SearchOptions {
            query: r#"parent:"D:\My Videos" *.mp4"#.into(),
            ..base.clone()
        };
        assert!(matches_path_query(&q_combo, r"D:\My Videos\cats.mp4", false, Some(10), 100));
        assert!(!matches_path_query(&q_combo, r"D:\My Videos\cats.png", false, Some(10), 100));
        assert!(!matches_path_query(&q_combo, r"D:\My Videos\sub\cats.mp4", false, Some(10), 100));

        let q_text = SearchOptions {
            query: r#"parent:"D:\My Videos" cats"#.into(),
            ..base.clone()
        };
        assert!(matches_path_query(&q_text, r"D:\My Videos\x12_cats.mp4", false, Some(10), 100));
        assert!(!matches_path_query(&q_text, r"D:\My Videos\dogs.mp4", false, Some(10), 100));

        // Quoted path: with spaces also works
        let q_path = SearchOptions {
            query: r#"path:"C:\Program Files""#.into(),
            ..base
        };
        assert!(matches_path_query(&q_path, r"C:\Program Files\App\a.exe", false, Some(10), 100));

        // HybridEngine + DeltaOverlay (including a brand-new folder only in overlay)
        let tmp = std::env::temp_dir().join("lighthing_parent_dir_query_test.lthg");
        let _ = std::fs::remove_file(&tmp);
        let entries = vec![
            RawInputEntry {
                full_path: r"D:\My Videos\a.mp4".into(),
                is_dir: false,
                size: Some(100),
                mtime_sec: 1000,
            },
            RawInputEntry {
                full_path: r"D:\My Videos\b.png".into(),
                is_dir: false,
                size: Some(50),
                mtime_sec: 1000,
            },
            RawInputEntry {
                full_path: r"D:\My Videos\sub\nested.mp4".into(),
                is_dir: false,
                size: Some(200),
                mtime_sec: 1000,
            },
            RawInputEntry {
                full_path: r"C:\root_clip.mp4".into(),
                is_dir: false,
                size: Some(10),
                mtime_sec: 1000,
            },
        ];
        IndexBuilder::build(entries, &tmp).unwrap();
        let eng = HybridEngine::open(&tmp, StorageMode::InMemory).unwrap();
        let mut ov = DeltaOverlay::new(eng.total_entries());
        ov.apply_upsert_prepared(r"E:\Unindexed\fresh.mp4", false, Some(77), 2000, 0, &[]);
        ov.apply_upsert_prepared(r"E:\Unindexed\sub\deep.mp4", false, Some(88), 2000, 0, &[]);
        let snap = ov.snapshot();

        let r1 = eng.search(
            &SearchOptions { query: r#"parent:"D:\My Videos""#.into(), ..Default::default() },
            Some(&snap),
        );
        let mut names1: Vec<&str> = r1.hits.iter().map(|h| h.name.as_str()).collect();
        names1.sort_unstable();
        assert_eq!(names1, vec!["a.mp4", "b.png"]);

        let r_root = eng.search(
            &SearchOptions { query: r"parent:C:\".into(), ..Default::default() },
            Some(&snap),
        );
        assert!(r_root.hits.iter().any(|h| h.name == "root_clip.mp4"));
        assert!(!r_root.hits.iter().any(|h| h.name == "a.mp4"));

        let r_ov = eng.search(
            &SearchOptions { query: r"parent:E:\Unindexed".into(), ..Default::default() },
            Some(&snap),
        );
        assert_eq!(r_ov.hits.len(), 1);
        assert_eq!(r_ov.hits[0].name, "fresh.mp4");

        drop(eng);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn may_match_path_without_meta_is_conservative_and_filters_fast() {
        let now = 1_797_900_000u32;
        let base = SearchOptions {
            now_unix_sec: Some(now),
            pinyin: true,
            ..Default::default()
        };
        let queries = [
            "rustdesk",
            "usb tree",
            "file: rustdesk",
            "ext:exe rustdesk",
            "ext:pdf a7",
            "size:>1mb rustdesk",
            "dm:today rustdesk",
            "!file: rustdesk",
            "!(rustdesk file:) tree",
            "rustdesk|tree",
            "folder: apps",
            r#"parent:"D:\Tools" *.exe"#,
        ];
        let samples = [
            (r"F:\EDA\RustDesk\RustDesk.exe", false, Some(428_056u64), now - 60),
            (r"F:\EDA\RustDesk\RustDesk.exe", false, Some(5_000_000u64), now - 60),
            (r"D:\Tools\rustdesk", true, None, now - 86_400 * 10),
            (r"D:\Tools\UsbTreeView.exe", false, Some(777_744u64), now - 100),
            (r"D:\Docs\A7196_Datasheet_v1.7.pdf", false, Some(1_000_000u64), now - 500),
            (r"D:\Apps\readme.txt", false, Some(10u64), now - 10),
            (r"D:\Apps\sub", true, None, now - 10),
            (r"D:\Tools\tool_tree.exe", false, Some(2_000_000u64), now - 10),
            (r"D:\Tools\.exe", false, Some(10u64), now - 10),
            (r"D:\Tools\noext", false, Some(10u64), now - 10),
        ];

        for q in queries {
            let opts = SearchOptions {
                query: q.into(),
                ..base.clone()
            };
            let matcher = CompiledPathMatcher::from_opts(&opts);
            for &(path, is_dir, size, mtime) in &samples {
                let exact = matcher.matches(path, is_dir, size, mtime);
                let pre = matcher.may_match_path_without_meta(path);
                if exact {
                    assert!(
                        pre,
                        "false negative for query={q:?} path={path:?} is_dir={is_dir} size={size:?}"
                    );
                }
            }
        }

        // Verify actual rejection power on obvious non-matches.
        let m_exe = CompiledPathMatcher::from_opts(&SearchOptions {
            query: "ext:exe rustdesk".into(),
            ..base.clone()
        });
        assert!(!m_exe.may_match_path_without_meta(r"D:\Apps\readme.txt"));
        assert!(!m_exe.may_match_path_without_meta(r"D:\Tools\UsbTreeView.exe"));
        assert!(!m_exe.may_match_path_without_meta(r"D:\Tools\.exe"));
        assert!(m_exe.may_match_path_without_meta(r"F:\EDA\RustDesk\RustDesk.exe"));

        let m_meta = CompiledPathMatcher::from_opts(&SearchOptions {
            query: "!file: rustdesk".into(),
            ..base
        });
        assert!(m_meta.may_match_path_without_meta(r"D:\Tools\rustdesk"));
        assert!(m_meta.may_match_path_without_meta(r"F:\EDA\RustDesk\RustDesk.exe"));
    }
}
