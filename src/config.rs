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

fn strip_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn strip_inline_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    for (idx, ch) in line.char_indices() {
        match ch {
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
    inner
        .split(',')
        .map(strip_quotes)
        .map(|s| s.trim().to_ascii_lowercase())
        .map(|s| s.strip_prefix("minecraft:").unwrap_or(&s).to_string())
        .filter(|s| !s.is_empty())
        .collect()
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
            audit_log_enabled: true,
            sounds_enabled: true,
        }
    }
}

impl TradeConfig {
    pub fn to_toml(&self) -> String {
        let blacklist = self
            .blacklisted_items
            .iter()
            .map(|s| format!("\"{}\"", s.replace('"', "")))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "# NXTrade configuration by JustSEMI\n\
             # Run /trade admin reload (or /nx reload) after editing.\n\
             \n\
             [general]\n\
             config_version = {}\n\
             # Language: \"en\" (English, default) or \"id\" (Indonesian)\n\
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

    pub fn parse_into(&mut self, text: &str) {
        for raw_line in text.lines() {
            let line = strip_inline_comment(raw_line).trim();
            if line.is_empty() || (line.starts_with('[') && line.ends_with(']')) {
                continue;
            }
            let Some((key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let val = raw_val.trim();
            match key {
                "config_version" => {
                    if let Ok(v) = val.parse::<u32>() {
                        self.config_version = v;
                    }
                }
                "lang" => {
                    if let Some(lang) = Lang::parse(val) {
                        self.lang = lang;
                    }
                }
                "request_timeout_secs" => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.request_timeout_secs = v.clamp(10, 120);
                    }
                }
                "request_cooldown_secs" => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.request_cooldown_secs = v.clamp(0, 60);
                    }
                }
                "countdown_secs" => {
                    if let Ok(v) = val.parse::<u8>() {
                        self.countdown_secs = v.clamp(1, 10);
                    }
                }
                "max_distance" => {
                    if let Ok(v) = val.parse::<f64>()
                        && v.is_finite()
                    {
                        self.max_distance = v.clamp(0.0, 10_000.0);
                    }
                }
                "same_world_only" => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.same_world_only = v;
                    }
                }
                "disable_in_creative" => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.disable_in_creative = v;
                    }
                }
                "block_shulker_boxes" => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.block_shulker_boxes = v;
                    }
                }
                "blacklisted_items" => {
                    self.blacklisted_items = parse_string_list(val);
                }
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
        cfg.parse_into(&text);
        if cfg.config_version < CONFIG_VERSION {
            let backup = data_dir.join("config.toml.bak");
            if !backup.exists() {
                let _ = fs::copy(&path, backup);
            }
            cfg.config_version = CONFIG_VERSION;
            let _ = fs::write(&path, cfg.to_toml());
        }
    } else {
        fs::write(&path, cfg.to_toml())
            .map_err(|err| format!("failed to write config.toml: {err}"))?;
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
             blacklisted_items = [\"minecraft:bedrock\", \"COMMAND_BLOCK\"]\n",
        );
        assert_eq!(cfg.lang, Lang::Id);
        assert_eq!(cfg.request_timeout_secs, 120);
        assert_eq!(cfg.countdown_secs, 1);
        assert_eq!(cfg.max_distance, 24.5);
        assert!(cfg.block_shulker_boxes);
        assert_eq!(cfg.blacklisted_items, vec!["bedrock", "command_block"]);

        let mut parsed = TradeConfig::default();
        parsed.parse_into(&cfg.to_toml());
        assert_eq!(parsed.lang, Lang::Id);
        assert_eq!(parsed.blacklisted_items, vec!["bedrock", "command_block"]);
        assert_eq!(parsed.max_distance, 24.5);
    }
}
