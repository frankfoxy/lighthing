use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExcludeConfig {
    pub enable_exclude: bool,
    pub exclude_hidden_and_system: bool,
    pub exclude_files: String,
    pub exclude_folders: Vec<String>,
    pub include_only_files: String,
}

impl Default for ExcludeConfig {
    fn default() -> Self {
        Self {
            enable_exclude: true,
            exclude_hidden_and_system: false,
            exclude_files: String::from("*.lnk;~$*"),
            exclude_folders: Vec::new(),
            include_only_files: String::new(),
        }
    }
}

#[derive(Clone, Debug)]
enum FolderPattern {
    Segment(Vec<u8>),
    Prefix(Vec<u8>),
}

#[derive(Clone, Debug, Default)]
pub struct CompiledExclude {
    pub enabled: bool,
    pub exclude_hidden_and_system: bool,
    file_globs: Vec<Vec<u8>>,
    include_only_globs: Vec<Vec<u8>>,
    folder_patterns: Vec<FolderPattern>,
}

fn split_patterns(spec: &str) -> Vec<Vec<u8>> {
    spec.split([';', '|'])
        .map(|s| s.trim().trim_matches('"'))
        .filter(|s| !s.is_empty())
        .map(|s| s.as_bytes().to_ascii_lowercase())
        .collect()
}

fn trim_trailing_seps(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() == 3 && b[1] == b':' && b[2] == b'\\' {
        return s;
    }
    s.trim_end_matches(['\\', '/'])
}

/// Case-insensitive wildcard matcher supporting `*` and `?` over UTF-8 byte slices
/// (ASCII-lowercased pattern matched against bytes).
#[inline]
pub fn glob_match_ci(pattern_lower: &[u8], text: &[u8]) -> bool {
    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < text.len() {
        if pi < pattern_lower.len()
            && (pattern_lower[pi] == b'?'
                || pattern_lower[pi] == text[ti].to_ascii_lowercase())
        {
            pi += 1;
            ti += 1;
        } else if pi < pattern_lower.len() && pattern_lower[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < pattern_lower.len() && pattern_lower[pi] == b'*' {
        pi += 1;
    }
    pi == pattern_lower.len()
}

impl CompiledExclude {
    pub fn from_config(cfg: &ExcludeConfig) -> Self {
        if !cfg.enable_exclude {
            return Self::default();
        }
        let mut folder_patterns = Vec::new();
        for raw in &cfg.exclude_folders {
            let trimmed = trim_trailing_seps(raw.trim().trim_matches('"'));
            if trimmed.is_empty() {
                continue;
            }
            let norm = trimmed.replace('/', "\\").as_bytes().to_ascii_lowercase();
            if norm.contains(&b'\\') || norm.contains(&b':') {
                folder_patterns.push(FolderPattern::Prefix(norm));
            } else {
                folder_patterns.push(FolderPattern::Segment(norm));
            }
        }
        Self {
            enabled: true,
            exclude_hidden_and_system: cfg.exclude_hidden_and_system,
            file_globs: split_patterns(&cfg.exclude_files),
            include_only_globs: split_patterns(&cfg.include_only_files),
            folder_patterns,
        }
    }

    pub fn is_active(&self) -> bool {
        self.enabled
            && (self.exclude_hidden_and_system
                || !self.file_globs.is_empty()
                || !self.include_only_globs.is_empty()
                || !self.folder_patterns.is_empty())
    }

    fn matches_folder_rule(&self, full_path: &str, name: &str) -> bool {
        if self.folder_patterns.is_empty() {
            return false;
        }
        let name_b = name.as_bytes();
        let full_clean = trim_trailing_seps(full_path);
        let full_b = full_clean.as_bytes();
        for pat in &self.folder_patterns {
            match pat {
                FolderPattern::Segment(seg) => {
                    if glob_match_ci(seg, name_b) {
                        return true;
                    }
                }
                FolderPattern::Prefix(pref) => {
                    if full_b.len() >= pref.len()
                        && full_b[..pref.len()].eq_ignore_ascii_case(pref)
                        && (full_b.len() == pref.len() || full_b[pref.len()] == b'\\')
                    {
                        return true;
                    }
                    if glob_match_ci(pref, full_b) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Returns `true` if a directory should be traversed and indexed.
    #[inline]
    pub fn allows_dir_descent(&self, full_path: &str, name: &str, hidden_or_sys: bool) -> bool {
        if !self.enabled {
            return true;
        }
        if self.exclude_hidden_and_system && hidden_or_sys {
            return false;
        }
        !self.matches_folder_rule(full_path, name)
    }

    /// Returns `true` if an entry (file or folder) passes the configured exclude/include rules.
    pub fn allows_entry(
        &self,
        full_path: &str,
        name: &str,
        is_dir: bool,
        hidden_or_sys: bool,
    ) -> bool {
        if !self.enabled {
            return true;
        }
        if self.exclude_hidden_and_system && hidden_or_sys {
            return false;
        }
        if is_dir {
            return !self.matches_folder_rule(full_path, name);
        }

        // Check parent folder exclusions against file's parent path
        if !self.folder_patterns.is_empty() {
            if let Some(pos) = full_path.rfind('\\') {
                let parent = &full_path[..pos];
                for pat in &self.folder_patterns {
                    match pat {
                        FolderPattern::Segment(seg) => {
                            if parent.split('\\').any(|s| glob_match_ci(seg, s.as_bytes())) {
                                return false;
                            }
                        }
                        FolderPattern::Prefix(pref) => {
                            let pb = parent.as_bytes();
                            if (pb.len() >= pref.len()
                                && pb[..pref.len()].eq_ignore_ascii_case(pref)
                                && (pb.len() == pref.len() || pb[pref.len()] == b'\\'))
                                || glob_match_ci(pref, pb)
                            {
                                return false;
                            }
                        }
                    }
                }
            }
        }

        let nb = name.as_bytes();
        if self.file_globs.iter().any(|g| glob_match_ci(g, nb)) {
            return false;
        }
        if !self.include_only_globs.is_empty()
            && !self.include_only_globs.iter().any(|g| glob_match_ci(g, nb))
        {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclude_globs_folders_and_hidden_rules() {
        let cfg = ExcludeConfig {
            enable_exclude: true,
            exclude_hidden_and_system: true,
            exclude_files: "*.lnk;~$*".into(),
            exclude_folders: vec![
                "C:\\Windows\\Temp".into(),
                "$Recycle.Bin".into(),
                "node_modules".into(),
            ],
            include_only_files: String::new(),
        };
        let comp = CompiledExclude::from_config(&cfg);
        assert!(comp.allows_entry(r"D:\work\notes.md", "notes.md", false, false));
        assert!(!comp.allows_entry(r"D:\work\app.LNK", "app.LNK", false, false));
        assert!(!comp.allows_entry(r"D:\work\~$spec.docx", "~$spec.docx", false, false));
        assert!(!comp.allows_entry(r"D:\work\secret.txt", "secret.txt", false, true));
        assert!(!comp.allows_dir_descent(r"C:\Windows\Temp", "Temp", false));
        assert!(!comp.allows_entry(r"C:\Windows\Temp\a.tmp", "a.tmp", false, false));
        assert!(!comp.allows_dir_descent(r"D:\proj\node_modules", "node_modules", false));
        assert!(!comp.allows_entry(r"D:\proj\node_modules\pkg\index.js", "index.js", false, false));

        // Folder named Windows itself isn't excluded by C:\Windows\Temp
        assert!(comp.allows_dir_descent(r"C:\Windows", "Windows", false));

        // include_only_files
        let inc_cfg = ExcludeConfig {
            enable_exclude: true,
            exclude_hidden_and_system: false,
            exclude_files: String::new(),
            exclude_folders: Vec::new(),
            include_only_files: "*.rs;*.v".into(),
        };
        let inc = CompiledExclude::from_config(&inc_cfg);
        assert!(inc.allows_entry(r"D:\src\main.rs", "main.rs", false, false));
        assert!(!inc.allows_entry(r"D:\src\readme.md", "readme.md", false, false));
        assert!(inc.allows_entry(r"D:\src", "src", true, false));
    }
}
