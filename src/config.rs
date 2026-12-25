use std::collections::HashSet;
use std::fs;
use std::path::Path;

pub const CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Id,
}

impl Lang {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Id => "id",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match strip_quotes(raw).to_ascii_lowercase().as_str() {
            "en" | "english" => Some(Self::En),
            "id" | "indonesian" => Some(Self::Id),
            _ => None,
        }
    }
}

pub const fn tr<'a>(lang: Lang, en: &'a str, id: &'a str) -> &'a str {
    match lang {
        Lang::En => en,
        Lang::Id => id,
    }
}

fn unescape_toml_double(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn escape_toml_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' | '\t' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn is_valid_item_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.' || b == b'/')
}

fn strip_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        unescape_toml_double(&trimmed[1..trimmed.len() - 1])
    } else if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn strip_inline_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double && escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_double && !in_single => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn parse_string_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for ch in inner.chars() {
        if in_double && escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => {
                current.push(ch);
                escaped = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                current.push(ch);
            }
            '\'' if !in_double => {
                in_single = !in_single;
                current.push(ch);
            }
            ',' if !in_double && !in_single => {
                let item = normalize_blacklist_entry(&current);
                if is_valid_item_id(&item) && !out.contains(&item) {
                    out.push(item);
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        let item = normalize_blacklist_entry(&current);
        if is_valid_item_id(&item) && !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

fn normalize_blacklist_entry(raw: &str) -> String {
    let unquoted = strip_quotes(raw);
    let lower = unquoted.trim().to_ascii_lowercase();
    lower
        .strip_prefix("minecraft:")
        .unwrap_or(&lower)
        .to_string()
}

#[derive(Debug, Clone)]
pub struct TradeConfig {
    pub config_version: u32,
    pub lang: Lang,
    pub request_timeout_secs: u64,
    pub request_cooldown_secs: u64,
    pub countdown_secs: u8,
    pub max_distance: f64,
    pub same_world_only: bool,
    pub disable_in_creative: bool,
    pub block_shulker_boxes: bool,
    pub blacklisted_items: Vec<String>,
    pub blacklisted_set: HashSet<String>,
    pub audit_log_enabled: bool,
    pub sounds_enabled: bool,
}

impl Default for TradeConfig {
    fn default() -> Self {
        Self {
            config_version: CONFIG_VERSION,
            lang: Lang::En,
            request_timeout_secs: 30,
            request_cooldown_secs: 5,
            countdown_secs: 3,
            max_distance: 16.0,
            same_world_only: true,
            disable_in_creative: true,
            block_shulker_boxes: false,
            blacklisted_items: Vec::new(),
            blacklisted_set: HashSet::new(),
            audit_log_enabled: true,
            sounds_enabled: true,
        }
    }
}

const CONFIG_HEADER: &str = r#"#  _   ___  _______              _
# | \ | \ \/ /_   _| __ __ _  __| | ___
# |  \| |\  /  | || '__/ _` |/ _` |/ _ \
# | |\  |/  \  | || | | (_| | (_| |  __/
# |_| \_/_/\_\ |_||_|  \__,_|\__,_|\___|
#
# Read-only GUI player trading for Pumpkin 0.3.0+ (requires NXCore)
# Author: JustSEMI
# Reload: /trade reload (or /nx reload)
"#;

impl TradeConfig {
    pub fn to_toml(&self) -> String {
        let blacklist = self
            .blacklisted_items
            .iter()
            .filter(|s| is_valid_item_id(s))
            .map(|s| format!("\"{}\"", escape_toml_string(s)))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{CONFIG_HEADER}\n\
             [general]\n\
             config_version = {}\n\
             # Output language: \"en\" or \"id\" (default: \"en\")\n\
             lang = \"{}\"\n\
             \n\
             [rules]\n\
             # Seconds before an unanswered trade request expires (10..120)\n\
             request_timeout_secs = {}\n\
             # Seconds a player must wait before sending another request (0..60)\n\
             request_cooldown_secs = {}\n\
             # Lock countdown seconds after both players press Ready (1..10)\n\
             countdown_secs = {}\n\
             # Max distance in blocks between trading players (0 = unlimited)\n\
             max_distance = {}\n\
             # Require both players to be in the same world/dimension\n\
             same_world_only = {}\n\
             # Block trading while either player is in Creative mode\n\
             disable_in_creative = {}\n\
             # Block shulker boxes from being offered in trades\n\
             block_shulker_boxes = {}\n\
             # Disallowed item IDs (without minecraft: prefix), e.g. [\"bedrock\", \"command_block\"]\n\
             blacklisted_items = [{}]\n\
             \n\
             [notifications]\n\
             # Append completed trades to plugins/data/nxtrade/trade.log\n\
             audit_log_enabled = {}\n\
             # Play UI confirmation and warning sounds\n\
             sounds_enabled = {}\n",
            CONFIG_VERSION,
            self.lang.as_str(),
            self.request_timeout_secs,
            self.request_cooldown_secs,
            self.countdown_secs,
            self.max_distance,
            self.same_world_only,
            self.disable_in_creative,
            self.block_shulker_boxes,
            blacklist,
            self.audit_log_enabled,
            self.sounds_enabled,
        )
    }

    #[cfg(test)]
    pub fn parse_into(&mut self, text: &str) {
        let _ = self.parse_into_checked(text);
    }

    pub fn parse_into_checked(&mut self, text: &str) -> Result<(), String> {
        let mut section = String::new();
        let mut saw_malformed_version: Option<String> = None;
        let mut invalid_distance: Option<String> = None;

        for raw_line in text.lines() {
            let line = strip_inline_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = sec.trim().to_ascii_lowercase();
                continue;
            }
            let Some((key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let val = raw_val.trim();

            if section.is_empty() || section == "general" {
                match key {
                    "config_version" => {
                        match val.parse::<u32>() {
                            Ok(v) if v >= 1 => self.config_version = v,
                            _ => saw_malformed_version = Some(val.to_string()),
                        }
                        continue;
                    }
                    "lang" => {
                        if let Some(lang) = Lang::parse(val) {
                            self.lang = lang;
                        }
                        continue;
                    }
                    _ => {}
                }
            }

            if section.is_empty() || section == "rules" {
                match key {
                    "request_timeout_secs" => {
                        if let Ok(v) = val.parse::<u64>() {
                            self.request_timeout_secs = v.clamp(10, 120);
                        }
                        continue;
                    }
                    "request_cooldown_secs" => {
                        if let Ok(v) = val.parse::<u64>() {
                            self.request_cooldown_secs = v.clamp(0, 60);
                        }
                        continue;
                    }
                    "countdown_secs" => {
                        if let Ok(v) = val.parse::<u8>() {
                            self.countdown_secs = v.clamp(1, 10);
                        }
                        continue;
                    }
                    "max_distance" => {
                        match val.parse::<f64>() {
                            Ok(v) if v.is_finite() && v >= 0.0 => {
                                self.max_distance = v.min(10_000.0);
                            }
                            _ => {
                                // Do not silently convert negative values into 0.0 (unlimited).
                                invalid_distance = Some(val.to_string());
                            }
                        }
                        continue;
                    }
                    "same_world_only" => {
                        if let Ok(v) = val.parse::<bool>() {
                            self.same_world_only = v;
                        }
                        continue;
                    }
                    "disable_in_creative" => {
                        if let Ok(v) = val.parse::<bool>() {
                            self.disable_in_creative = v;
                        }
                        continue;
                    }
                    "block_shulker_boxes" => {
                        if let Ok(v) = val.parse::<bool>() {
                            self.block_shulker_boxes = v;
                        }
                        continue;
                    }
                    "blacklisted_items" => {
                        self.blacklisted_items = parse_string_list(val);
                        self.blacklisted_set = self.blacklisted_items.iter().cloned().collect();
                        continue;
                    }
                    _ => {}
                }
            }

            if section.is_empty() || section == "notifications" {
                match key {
                    "audit_log_enabled" => {
                        if let Ok(v) = val.parse::<bool>() {
                            self.audit_log_enabled = v;
                        }
                    }
                    "sounds_enabled" => {
                        if let Ok(v) = val.parse::<bool>() {
                            self.sounds_enabled = v;
                        }
                    }
                    _ => {}
                }
            }
        }

        if let Some(bad) = saw_malformed_version {
            return Err(format!("invalid config_version value: {bad}"));
        }
        if let Some(bad) = invalid_distance {
            return Err(format!("invalid max_distance value (must be >= 0): {bad}"));
        }
        Ok(())
    }
}

fn write_file_atomic(path: &Path, content: &str) -> Result<(), String> {
    let tmp = path.with_extension("toml.tmp");
    {
        use std::io::Write;
        let mut file = fs::File::create(&tmp)
            .map_err(|err| format!("failed to create temp config file: {err}"))?;
        file.write_all(content.as_bytes())
            .map_err(|err| format!("failed to write temp config file: {err}"))?;
        file.sync_all()
            .map_err(|err| format!("failed to sync temp config file: {err}"))?;
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to replace config.toml atomically: {err}"));
    }
    Ok(())
}

pub fn load_or_create_config(data_dir: &Path) -> Result<TradeConfig, String> {
    if !data_dir.as_os_str().is_empty() && !data_dir.exists() {
        fs::create_dir_all(data_dir)
            .map_err(|err| format!("failed to create data folder: {err}"))?;
    }
    let path = data_dir.join("config.toml");
    let mut cfg = TradeConfig::default();
    if path.exists() {
        let text = fs::read_to_string(&path)
            .map_err(|err| format!("failed to read config.toml: {err}"))?;
        cfg.parse_into_checked(&text)?;
        if cfg.config_version < CONFIG_VERSION {
            let backup = data_dir.join("config.toml.bak");
            if !backup.exists() {
                write_file_atomic(&backup, &text)?;
            }
            cfg.config_version = CONFIG_VERSION;
            write_file_atomic(&path, &cfg.to_toml())?;
        }
    } else {
        write_file_atomic(&path, &cfg.to_toml())?;
    }
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trade_config_roundtrip_and_clamps() {
        let mut cfg = TradeConfig::default();
        cfg.parse_into(
            "lang = \"id\"\n\
             request_timeout_secs = 999\n\
             countdown_secs = 0\n\
             max_distance = 24.5\n\
             block_shulker_boxes = true\n\
             blacklisted_items = [\"minecraft:bedrock\", \"COMMAND_BLOCK\", \"bedrock\"]\n",
        );
        assert_eq!(cfg.lang, Lang::Id);
        assert_eq!(cfg.request_timeout_secs, 120);
        assert_eq!(cfg.countdown_secs, 1);
        assert_eq!(cfg.max_distance, 24.5);
        assert!(cfg.block_shulker_boxes);
        assert_eq!(cfg.blacklisted_items, vec!["bedrock", "command_block"]);
        assert!(cfg.blacklisted_set.contains("bedrock"));
        assert!(cfg.blacklisted_set.contains("command_block"));

        let mut parsed = TradeConfig::default();
        parsed.parse_into(&cfg.to_toml());
        assert_eq!(parsed.lang, Lang::Id);
        assert_eq!(parsed.blacklisted_items, vec!["bedrock", "command_block"]);
        assert_eq!(parsed.max_distance, 24.5);
    }

    #[test]
    fn negative_max_distance_and_wrong_section_are_rejected() {
        let mut cfg = TradeConfig::default();
        assert!(cfg.parse_into_checked("[rules]\nmax_distance = -1\n").is_err());
        assert_eq!(cfg.max_distance, 16.0);

        let mut sec_cfg = TradeConfig::default();
        sec_cfg
            .parse_into_checked(
                "[general]\nconfig_version = 1\n[other]\nlang = \"id\"\nmax_distance = 0\n\
                 [rules]\nblacklisted_items = [\"bad\\\"item\", \"diamond\"]\n",
            )
            .unwrap();
        assert_eq!(sec_cfg.lang, Lang::En);
        assert_eq!(sec_cfg.max_distance, 16.0);
        assert_eq!(sec_cfg.blacklisted_items, vec!["diamond"]);
    }
}
