mod config;
mod gui;
mod richtext;
mod trade;

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use pumpkin_plugin_api::{
    Context, EventHandler, EventPriority, EventRef, Inventory, ItemStack, Plugin, PluginMetadata,
    Result, Screen, Server, TextComponent,
    command::{
        Arg, ArgumentType, Command, CommandError, CommandNode, CommandSender, CommandSuggestion,
        CommandSuggestions, ConsumedArgs, StringType, SuggestionRequest,
    },
    commands::{CommandHandler, CommandSuggestionHandler},
    common::{GameMode, RgbColor},
    events::{
        EntityPickupItemEvent, InventoryClickEvent, InventoryCloseEvent, InventoryDragEvent,
        InventoryInteractEvent, InventoryOpenEvent, PlayerChangeWorldEvent,
        PlayerCommandPreprocessEvent, PlayerDeathEvent, PlayerDropItemEvent, PlayerInteractEvent,
        PlayerKickEvent, PlayerLeaveEvent, PlayerSwapHandsEvent, PlayerTeleportEvent,
    },
    host::common::{ClickType, NbtTag, NbtTree},
    host::sounds::{Sound, SoundCategory},
    permission::{Permission, PermissionDefault, PermissionLevel},
    player::Player,
    register_plugin, scheduler,
    uuid::Uuid,
};
use tracing::{error, info, warn};

use crate::config::{Lang, TradeConfig, load_or_create_config, tr};
use crate::gui::{
    COLOR_ACCENT, COLOR_CREAM, COLOR_DONE, COLOR_MUTED, COLOR_WARN, TradeView, build_trade_slots,
    create_trade_gui, update_trade_timer,
};
use crate::trade::{
    OWN_OFFER_SLOTS, OfferToggleResult, ReadyChangeResult, SLOT_CANCEL, SLOT_CLEAR, SLOT_READY,
    SessionPhase, Sha256, clear_offer_slots, format_audit_line, has_unique_slots,
    is_item_allowed_set, is_shulker_box, normalize_item_key, plan_transfer_slots,
    raw_slot_to_storage_slot, set_ready_state, toggle_offer_slot, try_begin_commit,
    within_distance,
};

type UuidKey = (u64, u64);

const PLUGIN_AUTHOR: &str = "JustSEMI";
const PLUGIN_VERSION: &str = env!("CARGO_PKG_VERSION");
const PERM_ROOT: &str = "nxtrade:command";
const PERM_SEND: &str = "nxtrade:command.send";
const PERM_ACCEPT: &str = "nxtrade:command.accept";
const PERM_DENY: &str = "nxtrade:command.deny";
const PERM_CANCEL: &str = "nxtrade:command.cancel";
const PERM_HELP: &str = "nxtrade:command.help";
const PERM_RELOAD: &str = "nxtrade:command.reload";

async fn require_perm(sender: &CommandSender, node: &str) -> std::result::Result<(), CommandError> {
    if sender.is_console() || sender.has_permission(node.to_string()).await {
        Ok(())
    } else {
        Err(CommandError::PermissionDenied)
    }
}
const MAX_NBT_FP_DEPTH: usize = 64;
const MAX_NBT_VISITED_NODES: usize = 8_192;
const MAX_AUDIT_LOG_BYTES: u64 = 2 * 1024 * 1024;
const GUI_OPEN_GUARD_TICKS: u64 = 3;

struct OfferedItem {
    storage_slot: u32,
    item_key: String,
    count: u32,
    nbt_fp: [u8; 32],
    nbt_tree: Arc<NbtTree>,
}

struct TradeSide {
    uuid: Uuid,
    key: UuidKey,
    name: String,
    offers: Vec<OfferedItem>,
    ready: bool,
    gui_inv: Option<Arc<Inventory>>,
    gui_gen: u64,
    opening: bool,
}

struct TradeSession {
    phase: SessionPhase,
    countdown_gen: u64,
    render_gen: u64,
    a: TradeSide,
    b: TradeSide,
}

impl TradeSession {
    fn split_mut(
        &mut self,
        key: &UuidKey,
    ) -> Option<(&mut SessionPhase, &mut u64, &mut TradeSide, &mut TradeSide)> {
        if &self.a.key == key {
            Some((
                &mut self.phase,
                &mut self.countdown_gen,
                &mut self.a,
                &mut self.b,
            ))
        } else if &self.b.key == key {
            Some((
                &mut self.phase,
                &mut self.countdown_gen,
                &mut self.b,
                &mut self.a,
            ))
        } else {
            None
        }
    }

    fn side(&self, key: &UuidKey) -> Option<&TradeSide> {
        if &self.a.key == key {
            Some(&self.a)
        } else if &self.b.key == key {
            Some(&self.b)
        } else {
            None
        }
    }
}

struct PendingRequest {
    from: Uuid,
    from_key: UuidKey,
    from_name: String,
    to_name: String,
    expires_at: u64,
}

struct TradeState {
    sessions: HashMap<u64, TradeSession>,
    player_session: HashMap<UuidKey, u64>,
    // Keyed by target UUID so each player sees one clear incoming request per sender.
    incoming: HashMap<UuidKey, Vec<PendingRequest>>,
    last_request_sent: HashMap<UuidKey, u64>,
}

impl TradeState {
    fn new() -> Self {
        Self {
            sessions: HashMap::new(),
            player_session: HashMap::new(),
            incoming: HashMap::new(),
            last_request_sent: HashMap::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ContainerMode {
    None,
    ItemCompound,
    ItemIdList,
}

static CONFIG: LazyLock<Mutex<Arc<TradeConfig>>> =
    LazyLock::new(|| Mutex::new(Arc::new(TradeConfig::default())));
static DATA_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));
static STATE: LazyLock<Mutex<TradeState>> = LazyLock::new(|| Mutex::new(TradeState::new()));
static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_GUI_GEN: AtomicU64 = AtomicU64::new(1);
static ACTIVE_TRADE_COUNT: AtomicUsize = AtomicUsize::new(0);

fn sync_active_count(st: &TradeState) {
    ACTIVE_TRADE_COUNT.store(st.player_session.len(), Ordering::Relaxed);
}

fn current_config() -> Option<Arc<TradeConfig>> {
    match CONFIG.lock() {
        Ok(guard) => Some(Arc::clone(&guard)),
        Err(_) => {
            error!("NXTrade CONFIG mutex is poisoned; blocking trade operations.");
            None
        }
    }
}

fn current_data_dir() -> Option<PathBuf> {
    DATA_DIR.lock().ok()?.clone()
}

fn uuid_key(id: Uuid) -> UuidKey {
    (id.high, id.low)
}

fn uuid_hex(id: Uuid) -> String {
    format!("{:016x}{:016x}", id.high, id.low)
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn rgb_text(text: &str, color: RgbColor) -> TextComponent {
    TextComponent::text(text).color_rgb(color).bold(false).italic(false)
}

fn styled_text(raw: &str, default_color: RgbColor) -> TextComponent {
    let base = crate::richtext::HexRgb {
        r: default_color.r,
        g: default_color.g,
        b: default_color.b,
    };
    let spans = crate::richtext::parse_styled_spans(raw, base);
    let mut root = TextComponent::text("").bold(false).italic(false);
    for span in spans {
        root = root.add_child(
            TextComponent::text(&span.text)
                .color_rgb(RgbColor {
                    r: span.color.r,
                    g: span.color.g,
                    b: span.color.b,
                })
                .bold(span.bold)
                .italic(span.italic),
        );
    }
    root
}

fn play_sound(player: &Player, sound: Sound, vol: f32, pitch: f32) {
    if current_config().is_some_and(|c| c.sounds_enabled) {
        player.play_sound(sound, SoundCategory::Ui, vol, pitch);
    }
}

fn is_in_trade(key: &UuidKey) -> bool {
    if ACTIVE_TRADE_COUNT.load(Ordering::Relaxed) == 0 {
        return false;
    }
    // Fail closed if STATE mutex is poisoned during active trades.
    STATE
        .lock()
        .map(|st| st.player_session.contains_key(key))
        .unwrap_or(true)
}

fn is_allowed_trade_command(raw: &str) -> bool {
    let trimmed = raw.trim().trim_start_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    let mut parts = lower.split_whitespace();
    let Some(root) = parts.next() else {
        return false;
    };
    if root != "trade" && root != "nxtrade" {
        return false;
    }
    matches!(parts.next(), Some("cancel" | "help" | "version" | "ver")) && parts.next().is_none()
}

fn nbt_tree_fingerprint(tree: &NbtTree) -> Option<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut budget = MAX_NBT_VISITED_NODES;
    hash_nbt_node(tree, tree.root, 0, &mut budget, &mut hasher)?;
    Some(hasher.finalize())
}

fn hash_nbt_node(
    tree: &NbtTree,
    idx: u32,
    depth: usize,
    budget: &mut usize,
    hasher: &mut Sha256,
) -> Option<()> {
    if depth > MAX_NBT_FP_DEPTH || *budget == 0 {
        return None;
    }
    *budget -= 1;
    let tag = tree.tags.get(idx as usize)?;
    match tag {
        NbtTag::Byte(v) => {
            hasher.update(&[1, *v as u8]);
        }
        NbtTag::Short(v) => {
            hasher.update(&[2]);
            hasher.update(&v.to_le_bytes());
        }
        NbtTag::Int(v) => {
            hasher.update(&[3]);
            hasher.update(&v.to_le_bytes());
        }
        NbtTag::Long(v) => {
            hasher.update(&[4]);
            hasher.update(&v.to_le_bytes());
        }
        NbtTag::Float(v) => {
            hasher.update(&[5]);
            hasher.update(&v.to_bits().to_le_bytes());
        }
        NbtTag::Double(v) => {
            hasher.update(&[6]);
            hasher.update(&v.to_bits().to_le_bytes());
        }
        NbtTag::ByteArray(vals) => {
            hasher.update(&[7]);
            hasher.update(&(vals.len() as u32).to_le_bytes());
            for v in vals {
                hasher.update(&[*v as u8]);
            }
        }
        NbtTag::StringTag(s) => {
            hasher.update(&[8]);
            hasher.update(&(s.len() as u32).to_le_bytes());
            hasher.update(s.as_bytes());
        }
        NbtTag::ListTag(items) => {
            hasher.update(&[9]);
            hasher.update(&(items.len() as u32).to_le_bytes());
            for &child in items {
                hash_nbt_node(tree, child, depth + 1, budget, hasher)?;
            }
        }
        NbtTag::Compound(entries) => {
            hasher.update(&[10]);
            let mut sorted: Vec<(&str, u32)> = entries
                .iter()
                .map(|e| (e.key.as_str(), e.value))
                .collect();
            sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));
            hasher.update(&(sorted.len() as u32).to_le_bytes());
            for (key, child) in sorted {
                hasher.update(&(key.len() as u32).to_le_bytes());
                hasher.update(key.as_bytes());
                hash_nbt_node(tree, child, depth + 1, budget, hasher)?;
            }
        }
        NbtTag::IntArray(vals) => {
            hasher.update(&[11]);
            hasher.update(&(vals.len() as u32).to_le_bytes());
            for v in vals {
                hasher.update(&v.to_le_bytes());
            }
        }
        NbtTag::LongArray(vals) => {
            hasher.update(&[12]);
            hasher.update(&(vals.len() as u32).to_le_bytes());
            for v in vals {
                hasher.update(&v.to_le_bytes());
            }
        }
    }
    Some(())
}

fn is_disallowed_item_id(raw_id: &str, block_shulkers: bool, blacklist: &HashSet<String>) -> bool {
    let norm = normalize_item_key(raw_id);
    if block_shulkers && is_shulker_box(&norm) {
        return true;
    }
    blacklist.contains(&norm)
}

fn nbt_contains_blacklisted_item(
    tree: &NbtTree,
    block_shulkers: bool,
    blacklist: &HashSet<String>,
) -> bool {
    if !block_shulkers && blacklist.is_empty() {
        return false;
    }
    let mut budget = MAX_NBT_VISITED_NODES;
    check_nbt_node_for_blacklist(
        tree,
        tree.root,
        0,
        ContainerMode::None,
        &mut budget,
        block_shulkers,
        blacklist,
    )
}

fn check_nbt_node_for_blacklist(
    tree: &NbtTree,
    idx: u32,
    depth: usize,
    mode: ContainerMode,
    budget: &mut usize,
    block_shulkers: bool,
    blacklist: &HashSet<String>,
) -> bool {
    if depth > MAX_NBT_FP_DEPTH || *budget == 0 {
        return true;
    }
    *budget -= 1;
    let Some(tag) = tree.tags.get(idx as usize) else {
        return false;
    };
    match tag {
        NbtTag::StringTag(raw_id) if mode == ContainerMode::ItemIdList => {
            is_disallowed_item_id(raw_id, block_shulkers, blacklist)
        }
        NbtTag::ListTag(items) => items.iter().any(|&child| {
            check_nbt_node_for_blacklist(
                tree,
                child,
                depth + 1,
                mode,
                budget,
                block_shulkers,
                blacklist,
            )
        }),
        NbtTag::Compound(entries) => {
            for entry in entries {
                let key = entry.key.as_str();
                if mode == ContainerMode::ItemCompound
                    && key == "id"
                    && let Some(NbtTag::StringTag(raw_id)) = tree.tags.get(entry.value as usize)
                    && is_disallowed_item_id(raw_id, block_shulkers, blacklist)
                {
                    return true;
                }
                let next_mode = match key {
                    "minecraft:container"
                    | "container"
                    | "minecraft:bundle_contents"
                    | "bundle_contents"
                    | "minecraft:charged_projectiles"
                    | "charged_projectiles"
                    | "minecraft:use_remainder"
                    | "use_remainder"
                    | "Items"
                    | "items"
                    | "Item"
                    | "item"
                    | "Book"
                    | "book"
                    | "ArmorItems"
                    | "HandItems"
                    | "equipment" => ContainerMode::ItemCompound,
                    "minecraft:pot_decorations" | "pot_decorations" => ContainerMode::ItemIdList,
                    "minecraft:custom_data"
                    | "custom_data"
                    | "minecraft:block_entity_data"
                    | "BlockEntityTag"
                    | "block_entity_data"
                    | "minecraft:entity_data"
                    | "entity_data"
                    | "minecraft:bucket_entity_data"
                    | "bucket_entity_data" => ContainerMode::None,
                    "components" | "tag" => mode,
                    _ => ContainerMode::None,
                };
                if check_nbt_node_for_blacklist(
                    tree,
                    entry.value,
                    depth + 1,
                    next_mode,
                    budget,
                    block_shulkers,
                    blacklist,
                ) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

async fn snapshot_item_for_offer(
    storage_slot: u32,
    item: &ItemStack,
    block_shulkers: bool,
    blacklist: &HashSet<String>,
) -> std::result::Result<OfferedItem, &'static str> {
    let item_key = normalize_item_key(&item.get_registry_key().await);
    let count = u32::from(item.get_count().await);
    if !is_item_allowed_set(&item_key, block_shulkers, blacklist) || count == 0 {
        return Err("blacklisted");
    }
    let tree = match item.to_nbt().await {
        Ok(Some(tree)) => tree,
        _ => return Err("invalid"),
    };
    if nbt_contains_blacklisted_item(&tree, block_shulkers, blacklist) {
        return Err("blacklisted");
    }
    let nbt_fp = nbt_tree_fingerprint(&tree).ok_or("invalid")?;
    // Confirm the tree round-trips into a preview ItemStack so partners see exact metadata.
    let _ = ItemStack::from_nbt(&tree).ok_or("invalid")?;
    Ok(OfferedItem {
        storage_slot,
        item_key,
        count,
        nbt_fp,
        nbt_tree: Arc::new(tree),
    })
}

async fn verify_item_matches(
    item: &ItemStack,
    item_key: &str,
    count: u32,
    nbt_fp: &[u8; 32],
    block_shulkers: bool,
    blacklist: &HashSet<String>,
) -> std::result::Result<ItemStack, &'static str> {
    let live_key = normalize_item_key(&item.get_registry_key().await);
    let live_count = u32::from(item.get_count().await);
    if live_key != item_key || live_count != count {
        return Err("changed");
    }
    if !is_item_allowed_set(&live_key, block_shulkers, blacklist) {
        return Err("blacklisted");
    }
    let tree = match item.to_nbt().await {
        Ok(Some(tree)) => tree,
        _ => return Err("changed"),
    };
    if nbt_contains_blacklisted_item(&tree, block_shulkers, blacklist) {
        return Err("blacklisted");
    }
    let live_fp = nbt_tree_fingerprint(&tree).ok_or("changed")?;
    if &live_fp != nbt_fp {
        return Err("changed");
    }
    Ok(item.clone().await)
}

fn append_audit_log(line: &str) {
    let Some(dir) = current_data_dir() else {
        return;
    };
    let path = dir.join("trade.log");
    if let Ok(meta) = fs::metadata(&path)
        && meta.len() >= MAX_AUDIT_LOG_BYTES
    {
        let rotated = dir.join("trade.log.old");
        if let Err(err) = fs::rename(&path, &rotated) {
            warn!("failed to rotate trade.log: {err}");
        }
    }
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut file) => {
            if let Err(err) = file.write_all(line.as_bytes()) {
                warn!("failed to write trade.log: {err}");
            }
        }
        Err(err) => warn!("failed to open trade.log: {err}"),
    }
}

fn purge_expired_requests(st: &mut TradeState, now: u64, cooldown_secs: u64) {
    st.incoming.retain(|_, list| {
        list.retain(|r| r.expires_at > now);
        !list.is_empty()
    });
    st.last_request_sent
        .retain(|_, &mut last| now.saturating_sub(last) < cooldown_secs);
}

fn validate_pair_conditions(a: &Player, b: &Player, cfg: &TradeConfig) -> Option<&'static str> {
    if a.get_health() <= 0.0 || b.get_health() <= 0.0 {
        return Some(tr(
            cfg.lang,
            "Trade cancelled: one of the players is dead.",
            "Trade dibatalkan: salah satu pemain mati.",
        ));
    }
    if cfg.disable_in_creative
        && (a.get_gamemode() == GameMode::Creative || b.get_gamemode() == GameMode::Creative)
    {
        return Some(tr(
            cfg.lang,
            "Trading is disabled in Creative mode.",
            "Trade dimatikan pada mode Creative.",
        ));
    }
    if !within_distance(
        &a.get_world().get_id(),
        a.get_position(),
        &b.get_world().get_id(),
        b.get_position(),
        cfg.same_world_only,
        cfg.max_distance,
    ) {
        return Some(tr(
            cfg.lang,
            "Players are too far apart or in different worlds.",
            "Pemain terlalu jauh atau berada di dunia berbeda.",
        ));
    }
    if a.get_inventory().get_cursor_item().is_some()
        || b.get_inventory().get_cursor_item().is_some()
    {
        return Some(tr(
            cfg.lang,
            "Drop your cursor item back into your inventory before trading.",
            "Kembalikan item di kursor ke inventory sebelum trade.",
        ));
    }
    None
}

fn is_render_current(session_id: u64, render_gen: u64) -> bool {
    STATE
        .lock()
        .ok()
        .and_then(|st| {
            st.sessions
                .get(&session_id)
                .map(|s| s.render_gen == render_gen)
        })
        .unwrap_or(false)
}

async fn render_session(server_ref: &Server, session_id: u64) {
    let Some(cfg) = current_config() else {
        return;
    };
    let snap = {
        let Ok(mut st) = STATE.lock() else { return };
        let Some(s) = st.sessions.get_mut(&session_id) else {
            return;
        };
        s.render_gen = s.render_gen.wrapping_add(1);
        let render_gen = s.render_gen;
        let trees_a: Vec<Arc<NbtTree>> = s.a.offers.iter().map(|o| Arc::clone(&o.nbt_tree)).collect();
        let trees_b: Vec<Arc<NbtTree>> = s.b.offers.iter().map(|o| Arc::clone(&o.nbt_tree)).collect();
        (
            render_gen,
            s.phase,
            s.a.uuid,
            s.a.name.clone(),
            s.a.ready,
            s.a.gui_inv.clone(),
            s.b.uuid,
            s.b.name.clone(),
            s.b.ready,
            s.b.gui_inv.clone(),
            trees_a,
            trees_b,
        )
    };
    let (
        render_gen,
        phase,
        id_a,
        name_a,
        ready_a,
        inv_a,
        id_b,
        name_b,
        ready_b,
        inv_b,
        trees_a,
        trees_b,
    ) = snap;

    // Preserve slot indices if any preview ever fails to deserialize.
    let prev_a: Vec<Option<ItemStack>> = trees_a.iter().map(|t| ItemStack::from_nbt(t)).collect();
    let prev_b: Vec<Option<ItemStack>> = trees_b.iter().map(|t| ItemStack::from_nbt(t)).collect();

    if let (Some(inv), Some(player)) = (inv_a, server_ref.get_player_by_uuid(id_a)) {
        let view = TradeView {
            lang: cfg.lang,
            self_name: &name_a,
            partner_name: &name_b,
            self_ready: ready_a,
            partner_ready: ready_b,
            phase,
            self_previews: &prev_a,
            partner_previews: &prev_b,
        };
        let slots = build_trade_slots(&view).await;
        if !is_render_current(session_id, render_gen) {
            return;
        }
        inv.set_all_items(slots).await;
        player.get_inventory().sync();
    }
    if let (Some(inv), Some(player)) = (inv_b, server_ref.get_player_by_uuid(id_b)) {
        let view = TradeView {
            lang: cfg.lang,
            self_name: &name_b,
            partner_name: &name_a,
            self_ready: ready_b,
            partner_ready: ready_a,
            phase,
            self_previews: &prev_b,
            partner_previews: &prev_a,
        };
        let slots = build_trade_slots(&view).await;
        if !is_render_current(session_id, render_gen) {
            return;
        }
        inv.set_all_items(slots).await;
        player.get_inventory().sync();
    }
}

async fn render_session_timer(server_ref: &Server, session_id: u64) {
    let Some(cfg) = current_config() else {
        return;
    };
    let snap = {
        let Ok(st) = STATE.lock() else { return };
        let Some(s) = st.sessions.get(&session_id) else {
            return;
        };
        (
            s.render_gen,
            s.phase,
            s.a.uuid,
            s.a.gui_inv.clone(),
            s.b.uuid,
            s.b.gui_inv.clone(),
        )
    };
    let (render_gen, phase, id_a, inv_a, id_b, inv_b) = snap;
    if let (Some(inv), Some(player)) = (inv_a, server_ref.get_player_by_uuid(id_a)) {
        if !is_render_current(session_id, render_gen) {
            return;
        }
        update_trade_timer(&inv, cfg.lang, phase).await;
        player.get_inventory().sync();
    }
    if let (Some(inv), Some(player)) = (inv_b, server_ref.get_player_by_uuid(id_b)) {
        if !is_render_current(session_id, render_gen) {
            return;
        }
        update_trade_timer(&inv, cfg.lang, phase).await;
        player.get_inventory().sync();
    }
}

async fn cancel_session(
    server_ref: &Server,
    session_id: u64,
    reason: &str,
    skip_close_for: Option<UuidKey>,
) {
    let removed = {
        let Ok(mut st) = STATE.lock() else { return };
        let Some(s) = st.sessions.get(&session_id) else {
            return;
        };
        if matches!(s.phase, SessionPhase::Committing) {
            return;
        }
        let Some(s) = st.sessions.remove(&session_id) else {
            return;
        };
        st.player_session.remove(&s.a.key);
        st.player_session.remove(&s.b.key);
        sync_active_count(&st);
        (s.a.uuid, s.a.key, s.b.uuid, s.b.key)
    };
    let (id_a, key_a, id_b, key_b) = removed;
    for (uid, key) in [(id_a, key_a), (id_b, key_b)] {
        if let Some(player) = server_ref.get_player_by_uuid(uid) {
            play_sound(&player, Sound::EntityVillagerNo, 0.55, 1.0);
            player.send_system_message(rgb_text(reason, COLOR_WARN), false);
            if skip_close_for != Some(key) {
                player.close_inventory().await;
            }
        }
    }
}

fn schedule_countdown_tick(session_id: u64, epoch: u64) {
    scheduler::schedule_delayed_task(20, move |server_ref| async move {
        let action = {
            let Ok(mut st) = STATE.lock() else { return };
            let Some(s) = st.sessions.get_mut(&session_id) else {
                return;
            };
            if s.countdown_gen != epoch {
                return;
            }
            match s.phase {
                SessionPhase::Countdown(secs) if secs > 1 => {
                    s.phase = SessionPhase::Countdown(secs - 1);
                    1u8
                }
                SessionPhase::Countdown(_) => {
                    s.phase = SessionPhase::Countdown(0);
                    if try_begin_commit(&mut s.phase) {
                        2u8
                    } else {
                        0u8
                    }
                }
                _ => 0u8,
            }
        };
        match action {
            1 => {
                let Some(cfg) = current_config() else {
                    cancel_session(
                        &server_ref,
                        session_id,
                        "Trade cancelled: configuration state unavailable.",
                        None,
                    )
                    .await;
                    return;
                };
                let pair = STATE
                    .lock()
                    .ok()
                    .and_then(|st| st.sessions.get(&session_id).map(|s| (s.a.uuid, s.b.uuid)));
                if let Some((id_a, id_b)) = pair {
                    let (Some(pa), Some(pb)) = (
                        server_ref.get_player_by_uuid(id_a),
                        server_ref.get_player_by_uuid(id_b),
                    ) else {
                        cancel_session(
                            &server_ref,
                            session_id,
                            tr(
                                cfg.lang,
                                "Trade cancelled: partner disconnected.",
                                "Trade dibatalkan: partner keluar.",
                            ),
                            None,
                        )
                        .await;
                        return;
                    };
                    if let Some(reason) = validate_pair_conditions(&pa, &pb, &cfg) {
                        cancel_session(&server_ref, session_id, reason, None).await;
                        return;
                    }
                    play_sound(&pa, Sound::UiButtonClick, 0.45, 1.25);
                    play_sound(&pb, Sound::UiButtonClick, 0.45, 1.25);
                }
                render_session_timer(&server_ref, session_id).await;
                schedule_countdown_tick(session_id, epoch);
            }
            2 => {
                commit_session(&server_ref, session_id).await;
            }
            _ => {}
        }
    });
}

fn force_remove_session(session_id: u64) -> Option<(Uuid, Uuid)> {
    let mut st = STATE.lock().ok()?;
    let s = st.sessions.remove(&session_id)?;
    st.player_session.remove(&s.a.key);
    st.player_session.remove(&s.b.key);
    sync_active_count(&st);
    Some((s.a.uuid, s.b.uuid))
}

async fn abort_commit(
    server_ref: &Server,
    session_id: u64,
    id_a: Uuid,
    id_b: Uuid,
    msg: &str,
) {
    force_remove_session(session_id);
    for uid in [id_a, id_b] {
        if let Some(p) = server_ref.get_player_by_uuid(uid) {
            play_sound(&p, Sound::EntityVillagerNo, 0.6, 0.9);
            p.send_system_message(rgb_text(msg, COLOR_WARN), false);
            p.close_inventory().await;
        }
    }
}

async fn revert_to_negotiating(server_ref: &Server, session_id: u64, msg: &str) {
    let pair = {
        let Ok(mut st) = STATE.lock() else { return };
        let Some(s) = st.sessions.get_mut(&session_id) else {
            return;
        };
        s.phase = SessionPhase::Negotiating;
        s.countdown_gen = s.countdown_gen.wrapping_add(1);
        s.a.ready = false;
        s.b.ready = false;
        (s.a.uuid, s.b.uuid)
    };
    for uid in [pair.0, pair.1] {
        if let Some(p) = server_ref.get_player_by_uuid(uid) {
            play_sound(&p, Sound::EntityVillagerNo, 0.55, 1.0);
            p.send_system_message(rgb_text(msg, COLOR_WARN), false);
        }
    }
    render_session(server_ref, session_id).await;
}

async fn rollback_cleared(
    server_ref: &Server,
    id_a: Uuid,
    name_a: &str,
    cleared_a: Vec<(u32, ItemStack, String)>,
    id_b: Uuid,
    name_b: &str,
    cleared_b: Vec<(u32, ItemStack, String)>,
    audit_enabled: bool,
) {
    for (uid, name, items) in [(id_a, name_a, cleared_a), (id_b, name_b, cleared_b)] {
        if items.is_empty() {
            continue;
        }
        let Some(player) = server_ref.get_player_by_uuid(uid) else {
            let lost: Vec<String> = items.into_iter().map(|(_, _, s)| s).collect();
            let note = format!(
                "{}\tROLLBACK_OFFLINE\t{name}({}) [{}]\n",
                now_unix_secs(),
                uuid_hex(uid),
                lost.join(", ")
            );
            error!("NXTrade rollback failed: {name} disconnected with cleared items: {}", lost.join(", "));
            if audit_enabled {
                append_audit_log(&note);
            }
            continue;
        };
        let pinv = player.get_inventory();
        let inv = pinv.as_inventory();
        for (slot, item, label) in items {
            if inv.get_item(slot).is_some() {
                error!("NXTrade rollback warning: slot {slot} occupied for {name} while restoring {label}");
                if audit_enabled {
                    append_audit_log(&format!(
                        "{}\tROLLBACK_OCCUPIED\t{name}({}) slot={slot} item={label}\n",
                        now_unix_secs(),
                        uuid_hex(uid),
                    ));
                }
                continue;
            }
            inv.set_item(slot, Some(item)).await;
            if inv.get_item(slot).is_none() {
                error!("NXTrade rollback warning: slot {slot} failed restoring {label} for {name}");
                if audit_enabled {
                    append_audit_log(&format!(
                        "{}\tROLLBACK_FAILED\t{name}({}) slot={slot} item={label}\n",
                        now_unix_secs(),
                        uuid_hex(uid),
                    ));
                }
            }
        }
        pinv.sync();
    }
}

async fn commit_session(server_ref: &Server, session_id: u64) {
    let payload = {
        let Ok(st) = STATE.lock() else { return };
        let Some(s) = st.sessions.get(&session_id) else {
            return;
        };
        if s.phase != SessionPhase::Committing {
            return;
        }
        let copy_offers = |list: &[OfferedItem]| {
            list.iter()
                .map(|o| (o.storage_slot, o.item_key.clone(), o.count, o.nbt_fp))
                .collect::<Vec<_>>()
        };
        (
            s.a.uuid,
            s.a.name.clone(),
            copy_offers(&s.a.offers),
            s.b.uuid,
            s.b.name.clone(),
            copy_offers(&s.b.offers),
        )
    };
    let (id_a, name_a, offers_a, id_b, name_b, offers_b) = payload;

    let Some(cfg) = current_config() else {
        abort_commit(
            server_ref,
            session_id,
            id_a,
            id_b,
            "Trade aborted: configuration state unavailable.",
        )
        .await;
        return;
    };

    let (Some(player_a), Some(player_b)) = (
        server_ref.get_player_by_uuid(id_a),
        server_ref.get_player_by_uuid(id_b),
    ) else {
        abort_commit(
            server_ref,
            session_id,
            id_a,
            id_b,
            tr(
                cfg.lang,
                "Trade cancelled: partner disconnected.",
                "Trade dibatalkan: partner keluar.",
            ),
        )
        .await;
        return;
    };

    if let Some(reason) = validate_pair_conditions(&player_a, &player_b, &cfg) {
        abort_commit(server_ref, session_id, id_a, id_b, reason).await;
        return;
    }

    let raw_slots_a: Vec<u32> = offers_a.iter().map(|o| o.0).collect();
    let raw_slots_b: Vec<u32> = offers_b.iter().map(|o| o.0).collect();
    if !has_unique_slots(&raw_slots_a) || !has_unique_slots(&raw_slots_b) {
        abort_commit(
            server_ref,
            session_id,
            id_a,
            id_b,
            tr(
                cfg.lang,
                "Trade cancelled: invalid duplicate offer slot.",
                "Trade dibatalkan: slot tawaran duplikat terdeteksi.",
            ),
        )
        .await;
        return;
    }

    let pinv_a = player_a.get_inventory();
    let pinv_b = player_b.get_inventory();
    let storage_a = pinv_a.get_storage_contents();
    let storage_b = pinv_b.get_storage_contents();

    let empty_a: Vec<u32> = storage_a
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.is_none().then_some(i as u32))
        .collect();
    let empty_b: Vec<u32> = storage_b
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.is_none().then_some(i as u32))
        .collect();

    let Some(dest_a) = plan_transfer_slots(&empty_a, &raw_slots_a, offers_b.len()) else {
        revert_to_negotiating(
            server_ref,
            session_id,
            &format!(
                "{} {}",
                name_a,
                tr(
                    cfg.lang,
                    "does not have enough free inventory slots.",
                    "tidak memiliki cukup slot inventory kosong.",
                )
            ),
        )
        .await;
        return;
    };
    let Some(dest_b) = plan_transfer_slots(&empty_b, &raw_slots_b, offers_a.len()) else {
        revert_to_negotiating(
            server_ref,
            session_id,
            &format!(
                "{} {}",
                name_b,
                tr(
                    cfg.lang,
                    "does not have enough free inventory slots.",
                    "tidak memiliki cukup slot inventory kosong.",
                )
            ),
        )
        .await;
        return;
    };

    let inv_a = pinv_a.as_inventory();
    let inv_b = pinv_b.as_inventory();
    let mut cleared_a: Vec<(u32, ItemStack, String)> = Vec::with_capacity(offers_a.len());
    let mut cleared_b: Vec<(u32, ItemStack, String)> = Vec::with_capacity(offers_b.len());
    let mut summary_a = Vec::with_capacity(offers_a.len());
    let mut summary_b = Vec::with_capacity(offers_b.len());

    // Verify-and-clear per slot immediately against live inventory and current blacklist rules.
    for (slot, item_key, count, nbt_fp) in &offers_a {
        if server_ref.get_player_by_uuid(id_a).is_none()
            || server_ref.get_player_by_uuid(id_b).is_none()
        {
            rollback_cleared(
                server_ref,
                id_a,
                &name_a,
                cleared_a,
                id_b,
                &name_b,
                cleared_b,
                cfg.audit_log_enabled,
            )
            .await;
            abort_commit(
                server_ref,
                session_id,
                id_a,
                id_b,
                tr(
                    cfg.lang,
                    "Trade cancelled: partner disconnected.",
                    "Trade dibatalkan: partner keluar.",
                ),
            )
            .await;
            return;
        }
        let Some(live) = inv_a.get_item(*slot) else {
            rollback_cleared(
                server_ref,
                id_a,
                &name_a,
                cleared_a,
                id_b,
                &name_b,
                cleared_b,
                cfg.audit_log_enabled,
            )
            .await;
            abort_commit(
                server_ref,
                session_id,
                id_a,
                id_b,
                tr(
                    cfg.lang,
                    "Trade aborted: an offered item changed or moved.",
                    "Trade dibatalkan: item tawaran berubah atau berpindah.",
                ),
            )
            .await;
            return;
        };
        let verified = match verify_item_matches(
            &live,
            item_key,
            *count,
            nbt_fp,
            cfg.block_shulker_boxes,
            &cfg.blacklisted_set,
        )
        .await
        {
            Ok(item) => item,
            Err(err) => {
                rollback_cleared(
                    server_ref,
                    id_a,
                    &name_a,
                    cleared_a,
                    id_b,
                    &name_b,
                    cleared_b,
                    cfg.audit_log_enabled,
                )
                .await;
                let msg = if err == "blacklisted" {
                    tr(
                        cfg.lang,
                        "Trade aborted: an offered item is now restricted.",
                        "Trade dibatalkan: item tawaran kini dilarang.",
                    )
                } else {
                    tr(
                        cfg.lang,
                        "Trade aborted: an offered item changed or moved.",
                        "Trade dibatalkan: item tawaran berubah atau berpindah.",
                    )
                };
                abort_commit(server_ref, session_id, id_a, id_b, msg).await;
                return;
            }
        };
        inv_a.set_item(*slot, None).await;
        if inv_a.get_item(*slot).is_some() {
            warn!("NXTrade rollback: failed clearing slot {slot} for {name_a}");
            rollback_cleared(
                server_ref,
                id_a,
                &name_a,
                cleared_a,
                id_b,
                &name_b,
                cleared_b,
                cfg.audit_log_enabled,
            )
            .await;
            abort_commit(
                server_ref,
                session_id,
                id_a,
                id_b,
                tr(
                    cfg.lang,
                    "Trade rolled back safely: inventory slot could not be cleared.",
                    "Trade dibatalkan dengan aman: slot inventory gagal dikosongkan.",
                ),
            )
            .await;
            return;
        }
        let label = format!("{item_key}x{count}");
        cleared_a.push((*slot, verified, label.clone()));
        summary_a.push(label);
    }

    for (slot, item_key, count, nbt_fp) in &offers_b {
        if server_ref.get_player_by_uuid(id_a).is_none()
            || server_ref.get_player_by_uuid(id_b).is_none()
        {
            rollback_cleared(
                server_ref,
                id_a,
                &name_a,
                cleared_a,
                id_b,
                &name_b,
                cleared_b,
                cfg.audit_log_enabled,
            )
            .await;
            abort_commit(
                server_ref,
                session_id,
                id_a,
                id_b,
                tr(
                    cfg.lang,
                    "Trade cancelled: partner disconnected.",
                    "Trade dibatalkan: partner keluar.",
                ),
            )
            .await;
            return;
        }
        let Some(live) = inv_b.get_item(*slot) else {
            rollback_cleared(
                server_ref,
                id_a,
                &name_a,
                cleared_a,
                id_b,
                &name_b,
                cleared_b,
                cfg.audit_log_enabled,
            )
            .await;
            abort_commit(
                server_ref,
                session_id,
                id_a,
                id_b,
                tr(
                    cfg.lang,
                    "Trade aborted: an offered item changed or moved.",
                    "Trade dibatalkan: item tawaran berubah atau berpindah.",
                ),
            )
            .await;
            return;
        };
        let verified = match verify_item_matches(
            &live,
            item_key,
            *count,
            nbt_fp,
            cfg.block_shulker_boxes,
            &cfg.blacklisted_set,
        )
        .await
        {
            Ok(item) => item,
            Err(err) => {
                rollback_cleared(
                    server_ref,
                    id_a,
                    &name_a,
                    cleared_a,
                    id_b,
                    &name_b,
                    cleared_b,
                    cfg.audit_log_enabled,
                )
                .await;
                let msg = if err == "blacklisted" {
                    tr(
                        cfg.lang,
                        "Trade aborted: an offered item is now restricted.",
                        "Trade dibatalkan: item tawaran kini dilarang.",
                    )
                } else {
                    tr(
                        cfg.lang,
                        "Trade aborted: an offered item changed or moved.",
                        "Trade dibatalkan: item tawaran berubah atau berpindah.",
                    )
                };
                abort_commit(server_ref, session_id, id_a, id_b, msg).await;
                return;
            }
        };
        inv_b.set_item(*slot, None).await;
        if inv_b.get_item(*slot).is_some() {
            warn!("NXTrade rollback: failed clearing slot {slot} for {name_b}");
            rollback_cleared(
                server_ref,
                id_a,
                &name_a,
                cleared_a,
                id_b,
                &name_b,
                cleared_b,
                cfg.audit_log_enabled,
            )
            .await;
            abort_commit(
                server_ref,
                session_id,
                id_a,
                id_b,
                tr(
                    cfg.lang,
                    "Trade rolled back safely: inventory slot could not be cleared.",
                    "Trade dibatalkan dengan aman: slot inventory gagal dikosongkan.",
                ),
            )
            .await;
            return;
        }
        let label = format!("{item_key}x{count}");
        cleared_b.push((*slot, verified, label.clone()));
        summary_b.push(label);
    }

    // Re-check both players online and every destination slot still empty before awarding.
    let (Some(final_a), Some(final_b)) = (
        server_ref.get_player_by_uuid(id_a),
        server_ref.get_player_by_uuid(id_b),
    ) else {
        rollback_cleared(
            server_ref,
            id_a,
            &name_a,
            cleared_a,
            id_b,
            &name_b,
            cleared_b,
            cfg.audit_log_enabled,
        )
        .await;
        abort_commit(
            server_ref,
            session_id,
            id_a,
            id_b,
            tr(
                cfg.lang,
                "Trade cancelled: partner disconnected.",
                "Trade dibatalkan: partner keluar.",
            ),
        )
        .await;
        return;
    };

    let final_pinv_a = final_a.get_inventory();
    let final_pinv_b = final_b.get_inventory();
    let final_inv_a = final_pinv_a.as_inventory();
    let final_inv_b = final_pinv_b.as_inventory();

    let dests_clear = dest_a.iter().all(|&s| final_inv_a.get_item(s).is_none())
        && dest_b.iter().all(|&s| final_inv_b.get_item(s).is_none());
    if !dests_clear {
        rollback_cleared(
            server_ref,
            id_a,
            &name_a,
            cleared_a,
            id_b,
            &name_b,
            cleared_b,
            cfg.audit_log_enabled,
        )
        .await;
        abort_commit(
            server_ref,
            session_id,
            id_a,
            id_b,
            tr(
                cfg.lang,
                "Trade rolled back safely: destination slot became occupied.",
                "Trade dibatalkan dengan aman: slot tujuan sudah terisi.",
            ),
        )
        .await;
        return;
    }

    for (dest_slot, (_, item, label)) in dest_a.into_iter().zip(cleared_b.into_iter()) {
        if final_inv_a.get_item(dest_slot).is_some() {
            error!("NXTrade commit error: dest slot {dest_slot} occupied for {name_a}, item={label}");
            if cfg.audit_log_enabled {
                append_audit_log(&format!(
                    "{}\tDELIVERY_OCCUPIED\t{name_a}({}) slot={dest_slot} item={label}\n",
                    now_unix_secs(),
                    uuid_hex(id_a),
                ));
            }
            continue;
        }
        final_inv_a.set_item(dest_slot, Some(item)).await;
    }
    for (dest_slot, (_, item, label)) in dest_b.into_iter().zip(cleared_a.into_iter()) {
        if final_inv_b.get_item(dest_slot).is_some() {
            error!("NXTrade commit error: dest slot {dest_slot} occupied for {name_b}, item={label}");
            if cfg.audit_log_enabled {
                append_audit_log(&format!(
                    "{}\tDELIVERY_OCCUPIED\t{name_b}({}) slot={dest_slot} item={label}\n",
                    now_unix_secs(),
                    uuid_hex(id_b),
                ));
            }
            continue;
        }
        final_inv_b.set_item(dest_slot, Some(item)).await;
    }
    final_pinv_a.sync();
    final_pinv_b.sync();

    // Remove session before closing GUIs so InventoryCloseEvent does not report cancellation.
    force_remove_session(session_id);

    if cfg.audit_log_enabled {
        append_audit_log(&format_audit_line(
            now_unix_secs(),
            &name_a,
            &uuid_hex(id_a),
            &summary_a,
            &name_b,
            &uuid_hex(id_b),
            &summary_b,
        ));
    }

    let ok_msg = match cfg.lang {
        Lang::En => "Trade completed.",
        Lang::Id => "Trade selesai.",
    };
    for (player, received) in [(&final_a, &summary_b), (&final_b, &summary_a)] {
        play_sound(player, Sound::BlockAmethystBlockChime, 0.85, 1.2);
        let detail = if received.is_empty() {
            tr(cfg.lang, "nothing", "tidak ada").to_string()
        } else {
            received.join(", ")
        };
        player.send_system_message(
            rgb_text(
                &format!(
                    "{ok_msg} {}: {detail}",
                    tr(cfg.lang, "Received", "Diterima")
                ),
                COLOR_DONE,
            ),
            false,
        );
        player.close_inventory().await;
    }
}

async fn start_trade_session(server_ref: &Server, player_a: Player, player_b: Player) {
    let Some(cfg) = current_config() else {
        return;
    };
    if let Some(reason) = validate_pair_conditions(&player_a, &player_b, &cfg) {
        player_a.send_system_message(rgb_text(reason, COLOR_WARN), false);
        player_b.send_system_message(rgb_text(reason, COLOR_WARN), false);
        return;
    }
    let key_a = uuid_key(player_a.get_id());
    let key_b = uuid_key(player_b.get_id());
    if key_a == key_b {
        return;
    }
    let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
    let gui_gen_a = NEXT_GUI_GEN.fetch_add(1, Ordering::Relaxed);
    let gui_gen_b = NEXT_GUI_GEN.fetch_add(1, Ordering::Relaxed);
    let name_a = player_a.get_name();
    let name_b = player_b.get_name();

    {
        let Ok(mut st) = STATE.lock() else { return };
        if st.player_session.contains_key(&key_a) || st.player_session.contains_key(&key_b) {
            player_a.send_system_message(
                rgb_text(
                    tr(
                        cfg.lang,
                        "One of the players is already in a trade.",
                        "Salah satu pemain sedang berada dalam trade.",
                    ),
                    COLOR_WARN,
                ),
                false,
            );
            return;
        }
        st.sessions.insert(
            session_id,
            TradeSession {
                phase: SessionPhase::Negotiating,
                countdown_gen: 0,
                render_gen: 0,
                a: TradeSide {
                    uuid: player_a.get_id(),
                    key: key_a,
                    name: name_a.clone(),
                    offers: Vec::new(),
                    ready: false,
                    gui_inv: None,
                    gui_gen: gui_gen_a,
                    opening: true,
                },
                b: TradeSide {
                    uuid: player_b.get_id(),
                    key: key_b,
                    name: name_b.clone(),
                    offers: Vec::new(),
                    ready: false,
                    gui_inv: None,
                    gui_gen: gui_gen_b,
                    opening: true,
                },
            },
        );
        st.player_session.insert(key_a, session_id);
        st.player_session.insert(key_b, session_id);
        sync_active_count(&st);
    }

    // Close any prior container cleanly before opening the trade GUI.
    player_a.close_inventory().await;
    player_b.close_inventory().await;

    let view_a = TradeView {
        lang: cfg.lang,
        self_name: &name_a,
        partner_name: &name_b,
        self_ready: false,
        partner_ready: false,
        phase: SessionPhase::Negotiating,
        self_previews: &[],
        partner_previews: &[],
    };
    let (gui_a, inv_a) = create_trade_gui(&view_a).await;
    let view_b = TradeView {
        lang: cfg.lang,
        self_name: &name_b,
        partner_name: &name_a,
        self_ready: false,
        partner_ready: false,
        phase: SessionPhase::Negotiating,
        self_previews: &[],
        partner_previews: &[],
    };
    let (gui_b, inv_b) = create_trade_gui(&view_b).await;

    let still_active = {
        let Ok(mut st) = STATE.lock() else { return };
        if let Some(s) = st.sessions.get_mut(&session_id) {
            s.a.gui_inv = Some(Arc::new(inv_a));
            s.b.gui_inv = Some(Arc::new(inv_b));
            true
        } else {
            false
        }
    };
    if !still_active {
        return;
    }

    // Re-fetch handles in case someone left while creating GUIs.
    let (Some(pa), Some(pb)) = (
        server_ref.get_player_by_uuid(player_a.get_id()),
        server_ref.get_player_by_uuid(player_b.get_id()),
    ) else {
        force_remove_session(session_id);
        return;
    };
    pa.open_gui(gui_a).await;
    pb.open_gui(gui_b).await;
    play_sound(&pa, Sound::UiButtonClick, 0.55, 1.1);
    play_sound(&pb, Sound::UiButtonClick, 0.55, 1.1);

    scheduler::schedule_delayed_task(GUI_OPEN_GUARD_TICKS, move |_server| async move {
        if let Ok(mut st) = STATE.lock()
            && let Some(s) = st.sessions.get_mut(&session_id)
        {
            if s.a.gui_gen == gui_gen_a {
                s.a.opening = false;
            }
            if s.b.gui_gen == gui_gen_b {
                s.b.opening = false;
            }
        }
    });
}

fn find_online_player_by_name(server_ref: &Server, target_name: &str) -> Option<Player> {
    server_ref
        .get_all_players()
        .into_iter()
        .find(|p| p.get_name().eq_ignore_ascii_case(target_name))
}

struct TradeSendCmd;

impl CommandHandler for TradeSendCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        server_ref: Server,
        args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        require_perm(&sender, PERM_SEND).await?;
        let Some(cfg) = current_config() else {
            return Err(CommandError::CommandFailed(rgb_text(
                "NXTrade configuration state is unavailable.",
                COLOR_WARN,
            )));
        };
        let Some(player) = sender.as_player() else {
            return Err(CommandError::CommandFailed(rgb_text(
                tr(cfg.lang, "Players only.", "Hanya untuk pemain."),
                COLOR_WARN,
            )));
        };
        let Arg::Simple(target_name) = args.get_value("player") else {
            return Err(CommandError::CommandFailed(rgb_text(
                tr(cfg.lang, "Invalid player name.", "Nama pemain tidak valid."),
                COLOR_WARN,
            )));
        };
        let Some(target) = find_online_player_by_name(&server_ref, &target_name) else {
            return Err(CommandError::CommandFailed(rgb_text(
                tr(cfg.lang, "Player is not online.", "Pemain sedang tidak online."),
                COLOR_WARN,
            )));
        };
        if uuid_key(target.get_id()) == uuid_key(player.get_id()) {
            return Err(CommandError::CommandFailed(rgb_text(
                tr(
                    cfg.lang,
                    "You cannot trade with yourself.",
                    "Tidak bisa trade dengan diri sendiri.",
                ),
                COLOR_WARN,
            )));
        }
        if let Some(reason) = validate_pair_conditions(&player, &target, &cfg) {
            return Err(CommandError::CommandFailed(rgb_text(reason, COLOR_WARN)));
        }

        let from_key = uuid_key(player.get_id());
        let to_key = uuid_key(target.get_id());
        let now = now_unix_secs();

        {
            let Ok(mut st) = STATE.lock() else {
                return Ok(0);
            };
            purge_expired_requests(&mut st, now, cfg.request_cooldown_secs);
            if st.player_session.contains_key(&from_key) || st.player_session.contains_key(&to_key)
            {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(
                        cfg.lang,
                        "One of the players is already in a trade.",
                        "Salah satu pemain sedang berada dalam trade.",
                    ),
                    COLOR_WARN,
                )));
            }
            if let Some(&last) = st.last_request_sent.get(&from_key)
                && now.saturating_sub(last) < cfg.request_cooldown_secs
            {
                let wait = cfg.request_cooldown_secs - now.saturating_sub(last);
                return Err(CommandError::CommandFailed(rgb_text(
                    &format!(
                        "{} {wait}s.",
                        tr(
                            cfg.lang,
                            "Wait before sending another request:",
                            "Tunggu sebelum mengirim permintaan lagi:"
                        )
                    ),
                    COLOR_WARN,
                )));
            }
            let list = st.incoming.entry(to_key).or_default();
            list.retain(|r| r.from_key != from_key);
            list.push(PendingRequest {
                from: player.get_id(),
                from_key,
                from_name: player.get_name(),
                to_name: target.get_name(),
                expires_at: now.saturating_add(cfg.request_timeout_secs),
            });
            st.last_request_sent.insert(from_key, now);
        }

        let timeout = cfg.request_timeout_secs;
        let from_name = player.get_name();
        let to_name = target.get_name();
        player.send_system_message(
            rgb_text(
                &match cfg.lang {
                    Lang::En => {
                        format!("Trade request sent to {to_name} (expires in {timeout}s).")
                    }
                    Lang::Id => {
                        format!("Permintaan trade dikirim ke {to_name} (kadaluarsa {timeout}d).")
                    }
                },
                COLOR_ACCENT,
            ),
            false,
        );
        target.send_system_message(
            rgb_text(
                &match cfg.lang {
                    Lang::En => format!(
                        "{from_name} wants to trade. Run /trade accept {from_name} or /trade deny {from_name}."
                    ),
                    Lang::Id => format!(
                        "{from_name} mengajak trade. Ketik /trade accept {from_name} atau /trade deny {from_name}."
                    ),
                },
                COLOR_ACCENT,
            ),
            false,
        );
        play_sound(&target, Sound::EntityExperienceOrbPickup, 0.65, 1.15);
        Ok(1)
    }
}

struct TradeAcceptCmd {
    with_player: bool,
}

impl CommandHandler for TradeAcceptCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        server_ref: Server,
        args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        require_perm(&sender, PERM_ACCEPT).await?;
        let Some(cfg) = current_config() else {
            return Err(CommandError::CommandFailed(rgb_text(
                "NXTrade configuration state is unavailable.",
                COLOR_WARN,
            )));
        };
        let Some(player) = sender.as_player() else {
            return Err(CommandError::CommandFailed(rgb_text(
                tr(cfg.lang, "Players only.", "Hanya untuk pemain."),
                COLOR_WARN,
            )));
        };
        let to_key = uuid_key(player.get_id());
        let wanted = if self.with_player {
            match args.get_value("player") {
                Arg::Simple(s) => Some(s.to_string()),
                _ => None,
            }
        } else {
            None
        };
        let (from_uuid, from_key) = {
            let Ok(mut st) = STATE.lock() else {
                return Ok(0);
            };
            purge_expired_requests(&mut st, now_unix_secs(), cfg.request_cooldown_secs);
            if st.player_session.contains_key(&to_key) {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(
                        cfg.lang,
                        "You are already in a trade.",
                        "Kamu sedang berada dalam trade.",
                    ),
                    COLOR_WARN,
                )));
            }
            let Some(list) = st.incoming.get(&to_key) else {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(
                        cfg.lang,
                        "No pending trade request.",
                        "Tidak ada permintaan trade.",
                    ),
                    COLOR_WARN,
                )));
            };
            if wanted.is_none() && list.len() > 1 {
                let names = list
                    .iter()
                    .map(|r| r.from_name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(CommandError::CommandFailed(rgb_text(
                    &match cfg.lang {
                        Lang::En => {
                            format!("Multiple requests pending ({names}). Use /trade accept <player>.")
                        }
                        Lang::Id => {
                            format!("Ada beberapa permintaan ({names}). Gunakan /trade accept <player>.")
                        }
                    },
                    COLOR_WARN,
                )));
            }
            let idx = if let Some(ref w) = wanted {
                list.iter().position(|r| r.from_name.eq_ignore_ascii_case(w))
            } else {
                list.len().checked_sub(1)
            };
            let Some(idx) = idx else {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(
                        cfg.lang,
                        "No matching trade request.",
                        "Permintaan trade tidak ditemukan.",
                    ),
                    COLOR_WARN,
                )));
            };
            (list[idx].from, list[idx].from_key)
        };
        let Some(from_player) = server_ref.get_player_by_uuid(from_uuid) else {
            if let Ok(mut st) = STATE.lock()
                && let Some(list) = st.incoming.get_mut(&to_key)
            {
                list.retain(|r| r.from_key != from_key);
                if list.is_empty() {
                    st.incoming.remove(&to_key);
                }
            }
            return Err(CommandError::CommandFailed(rgb_text(
                tr(
                    cfg.lang,
                    "That player is no longer online.",
                    "Pemain tersebut sudah keluar.",
                ),
                COLOR_WARN,
            )));
        };
        if let Some(reason) = validate_pair_conditions(&from_player, &player, &cfg) {
            return Err(CommandError::CommandFailed(rgb_text(reason, COLOR_WARN)));
        }
        {
            let Ok(mut st) = STATE.lock() else {
                return Ok(0);
            };
            purge_expired_requests(&mut st, now_unix_secs(), cfg.request_cooldown_secs);
            if st.player_session.contains_key(&to_key) || st.player_session.contains_key(&from_key)
            {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(
                        cfg.lang,
                        "One of the players is already in a trade.",
                        "Salah satu pemain sedang berada dalam trade.",
                    ),
                    COLOR_WARN,
                )));
            }
            let Some(list) = st.incoming.get_mut(&to_key) else {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(
                        cfg.lang,
                        "No pending trade request.",
                        "Tidak ada permintaan trade.",
                    ),
                    COLOR_WARN,
                )));
            };
            let Some(idx) = list.iter().position(|r| r.from_key == from_key) else {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(
                        cfg.lang,
                        "No matching trade request.",
                        "Permintaan trade tidak ditemukan.",
                    ),
                    COLOR_WARN,
                )));
            };
            list.remove(idx);
            if list.is_empty() {
                st.incoming.remove(&to_key);
            }
        }
        start_trade_session(&server_ref, from_player, player).await;
        Ok(1)
    }
}

struct TradeDenyCmd {
    with_player: bool,
}

impl CommandHandler for TradeDenyCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        server_ref: Server,
        args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        require_perm(&sender, PERM_DENY).await?;
        let Some(cfg) = current_config() else {
            return Err(CommandError::CommandFailed(rgb_text(
                "NXTrade configuration state is unavailable.",
                COLOR_WARN,
            )));
        };
        let Some(player) = sender.as_player() else {
            return Err(CommandError::CommandFailed(rgb_text(
                tr(cfg.lang, "Players only.", "Hanya untuk pemain."),
                COLOR_WARN,
            )));
        };
        let to_key = uuid_key(player.get_id());
        let wanted = if self.with_player {
            match args.get_value("player") {
                Arg::Simple(s) => Some(s.to_string()),
                _ => None,
            }
        } else {
            None
        };
        let req = {
            let Ok(mut st) = STATE.lock() else {
                return Ok(0);
            };
            purge_expired_requests(&mut st, now_unix_secs(), cfg.request_cooldown_secs);
            let Some(list) = st.incoming.get_mut(&to_key) else {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(
                        cfg.lang,
                        "No pending trade request.",
                        "Tidak ada permintaan trade.",
                    ),
                    COLOR_WARN,
                )));
            };
            let idx = if let Some(ref w) = wanted {
                list.iter().position(|r| r.from_name.eq_ignore_ascii_case(w))
            } else {
                list.len().checked_sub(1)
            };
            let Some(idx) = idx else {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(
                        cfg.lang,
                        "No matching trade request.",
                        "Permintaan trade tidak ditemukan.",
                    ),
                    COLOR_WARN,
                )));
            };
            let req = list.remove(idx);
            if list.is_empty() {
                st.incoming.remove(&to_key);
            }
            req
        };
        player.send_system_message(
            rgb_text(
                &match cfg.lang {
                    Lang::En => format!("Declined trade request from {}.", req.from_name),
                    Lang::Id => format!("Menolak permintaan trade dari {}.", req.from_name),
                },
                COLOR_MUTED,
            ),
            false,
        );
        if let Some(other) = server_ref.get_player_by_uuid(req.from) {
            other.send_system_message(
                rgb_text(
                    &match cfg.lang {
                        Lang::En => format!("{} declined your trade request.", req.to_name),
                        Lang::Id => format!("{} menolak permintaan trade kamu.", req.to_name),
                    },
                    COLOR_WARN,
                ),
                false,
            );
        }
        Ok(1)
    }
}

struct TradeCancelCmd;

impl CommandHandler for TradeCancelCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        server_ref: Server,
        _args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        require_perm(&sender, PERM_CANCEL).await?;
        let lang = current_config().map(|c| c.lang).unwrap_or(Lang::En);
        let Some(player) = sender.as_player() else {
            return Err(CommandError::CommandFailed(rgb_text(
                tr(lang, "Players only.", "Hanya untuk pemain."),
                COLOR_WARN,
            )));
        };
        let key = uuid_key(player.get_id());
        let active_sid = STATE
            .lock()
            .ok()
            .and_then(|st| st.player_session.get(&key).copied());
        if let Some(sid) = active_sid {
            cancel_session(
                &server_ref,
                sid,
                &match lang {
                    Lang::En => format!("Trade cancelled by {}.", player.get_name()),
                    Lang::Id => format!("Trade dibatalkan oleh {}.", player.get_name()),
                },
                None,
            )
            .await;
            return Ok(1);
        }
        let mut removed = 0usize;
        if let Ok(mut st) = STATE.lock() {
            for list in st.incoming.values_mut() {
                let before = list.len();
                list.retain(|r| r.from_key != key);
                removed += before - list.len();
            }
            st.incoming.retain(|_, list| !list.is_empty());
        }
        let msg = if removed > 0 {
            tr(
                lang,
                "Pending trade request cancelled.",
                "Permintaan trade dibatalkan.",
            )
        } else {
            tr(
                lang,
                "No active trade or outgoing request.",
                "Tidak ada trade atau permintaan aktif.",
            )
        };
        player.send_system_message(rgb_text(msg, COLOR_MUTED), false);
        Ok(1)
    }
}

struct TradeVersionCmd;

impl CommandHandler for TradeVersionCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        require_perm(&sender, PERM_HELP).await?;
        let lang = current_config().map(|c| c.lang).unwrap_or(Lang::En);
        sender.send_message(
            styled_text(
                &format!("NXTrade v{PLUGIN_VERSION}"),
                COLOR_ACCENT,
            )
            .add_child(rgb_text(&format!(" by {PLUGIN_AUTHOR}"), COLOR_CREAM)),
        );
        sender.send_message(rgb_text(
            tr(
                lang,
                "Requires NXCore. Anti-dupe trading with read-only GUI and NBT checks.",
                "Membutuhkan NXCore. Trade anti-dupe dengan GUI terkunci dan cek NBT.",
            ),
            COLOR_MUTED,
        ));
        Ok(1)
    }
}

struct TradeHelpCmd;

impl CommandHandler for TradeHelpCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        require_perm(&sender, PERM_HELP).await?;
        let lang = current_config().map(|c| c.lang).unwrap_or(Lang::En);
        sender.send_message(
            TextComponent::text(&format!("NXTrade v{PLUGIN_VERSION}"))
                .color_rgb(COLOR_ACCENT)
                .bold(true)
                .italic(false),
        );
        let lines = match lang {
            Lang::En => [
                "/nxtrade help : show command help",
                "/nxtrade <player> : send a trade request",
                "/nxtrade accept [player] : accept incoming request",
                "/nxtrade deny [player] : decline incoming request",
                "/nxtrade cancel : cancel active trade or request",
                "/nxtrade version : show version and author",
                "Aliases: /trade",
            ],
            Lang::Id => [
                "/nxtrade help : tampilkan bantuan perintah",
                "/nxtrade <player> : kirim permintaan trade",
                "/nxtrade accept [player] : terima permintaan masuk",
                "/nxtrade deny [player] : tolak permintaan masuk",
                "/nxtrade cancel : batalkan trade atau permintaan aktif",
                "/nxtrade version : info versi dan pembuat",
                "Alias: /trade",
            ],
        };
        for line in lines {
            sender.send_message(rgb_text(line, COLOR_CREAM));
        }
        if sender.is_console() || sender.has_permission(PERM_RELOAD.to_string()).await {
            sender.send_message(rgb_text("/nxtrade reload", COLOR_MUTED));
        }
        Ok(1)
    }
}

struct TradeAdminReloadCmd;

impl CommandHandler for TradeAdminReloadCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        if !sender.is_console() && !sender.has_permission(PERM_RELOAD.to_string()).await {
            return Err(CommandError::PermissionDenied);
        }
        let lang = current_config().map(|c| c.lang).unwrap_or(Lang::En);
        let Some(dir) = current_data_dir() else {
            return Err(CommandError::CommandFailed(rgb_text(
                tr(
                    lang,
                    "Plugin data folder is not available.",
                    "Folder data plugin belum tersedia.",
                ),
                COLOR_WARN,
            )));
        };
        match load_or_create_config(&dir) {
            Ok(cfg) => {
                let new_lang = cfg.lang;
                let Ok(mut slot) = CONFIG.lock() else {
                    return Err(CommandError::CommandFailed(rgb_text(
                        "NXTrade configuration lock is poisoned.",
                        COLOR_WARN,
                    )));
                };
                *slot = Arc::new(cfg);
                sender.send_message(rgb_text(
                    tr(
                        new_lang,
                        "NXTrade config.toml reloaded.",
                        "config.toml NXTrade dimuat ulang.",
                    ),
                    COLOR_ACCENT,
                ));
                Ok(1)
            }
            Err(err) => Err(CommandError::CommandFailed(rgb_text(&err, COLOR_WARN))),
        }
    }
}

struct InventoryClickHandler;

impl EventHandler<InventoryClickEvent> for InventoryClickHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, InventoryClickEvent>) {
        let Ok(mut ev) = event.get() else { return };
        let player_id = ev.player.get_id();
        let key = uuid_key(player_id);

        let session_id = {
            let Ok(st) = STATE.lock() else { return };
            st.player_session.get(&key).copied()
        };
        let Some(session_id) = session_id else {
            return;
        };

        // Always cancel every inventory interaction while in an active trade.
        ev.cancelled = true;
        let raw_slot = ev.raw_slot;
        let click_type = ev.click_type;
        let window_ok = ev.window_type == Some(Screen::Generic9x6);
        let clicked_item = ev.clicked_item.take();
        let _ = event.set(ev);

        if !window_ok {
            return;
        }
        if !matches!(
            click_type,
            ClickType::Left | ClickType::Right | ClickType::ShiftLeft | ClickType::ShiftRight
        ) {
            return;
        }
        let Some(player) = server_ref.get_player_by_uuid(player_id) else {
            return;
        };
        let Some(cfg) = current_config() else {
            return;
        };

        if (0..54).contains(&raw_slot) {
            let slot = raw_slot as u32;
            if slot == SLOT_CANCEL {
                cancel_session(
                    &server_ref,
                    session_id,
                    &match cfg.lang {
                        Lang::En => format!("Trade cancelled by {}.", player.get_name()),
                        Lang::Id => format!("Trade dibatalkan oleh {}.", player.get_name()),
                    },
                    None,
                )
                .await;
                return;
            }
            if slot == SLOT_READY {
                let mut start_epoch = None;
                let result = {
                    let Ok(mut st) = STATE.lock() else { return };
                    let Some(s) = st.sessions.get_mut(&session_id) else {
                        return;
                    };
                    let Some((phase, epoch, own, partner)) = s.split_mut(&key) else {
                        return;
                    };
                    let res =
                        set_ready_state(phase, &mut own.ready, partner.ready, cfg.countdown_secs);
                    if matches!(res, ReadyChangeResult::StartCountdown) {
                        *epoch = epoch.wrapping_add(1);
                        start_epoch = Some(*epoch);
                    } else if matches!(res, ReadyChangeResult::CancelCountdown) {
                        *epoch = epoch.wrapping_add(1);
                    }
                    res
                };
                if matches!(result, ReadyChangeResult::Locked) {
                    return;
                }
                play_sound(&player, Sound::UiButtonClick, 0.55, 1.15);
                render_session(&server_ref, session_id).await;
                if let Some(epoch) = start_epoch {
                    schedule_countdown_tick(session_id, epoch);
                }
                return;
            }
            if slot == SLOT_CLEAR {
                let changed = {
                    let Ok(mut st) = STATE.lock() else { return };
                    let Some(s) = st.sessions.get_mut(&session_id) else {
                        return;
                    };
                    let mut own_slots: Vec<u32> = Vec::new();
                    let Some((phase, epoch, own, partner)) = s.split_mut(&key) else {
                        return;
                    };
                    own_slots.extend(own.offers.iter().map(|o| o.storage_slot));
                    let changed =
                        clear_offer_slots(phase, &mut own_slots, &mut own.ready, &mut partner.ready);
                    if changed {
                        own.offers.clear();
                        *epoch = epoch.wrapping_add(1);
                    }
                    changed
                };
                if changed {
                    play_sound(&player, Sound::UiButtonClick, 0.5, 0.9);
                    render_session(&server_ref, session_id).await;
                }
                return;
            }
            if let Some(offer_idx) = OWN_OFFER_SLOTS.iter().position(|&s| s == slot) {
                let removed = {
                    let Ok(mut st) = STATE.lock() else { return };
                    let Some(s) = st.sessions.get_mut(&session_id) else {
                        return;
                    };
                    if matches!(s.phase, SessionPhase::Committing) {
                        return;
                    }
                    let Some((phase, epoch, own, partner)) = s.split_mut(&key) else {
                        return;
                    };
                    if offer_idx >= own.offers.len() {
                        return;
                    }
                    let target_storage = own.offers[offer_idx].storage_slot;
                    let mut slot_ids: Vec<u32> = own.offers.iter().map(|o| o.storage_slot).collect();
                    let res = toggle_offer_slot(
                        phase,
                        &mut slot_ids,
                        &mut own.ready,
                        &mut partner.ready,
                        target_storage,
                    );
                    if res == OfferToggleResult::Removed {
                        own.offers.remove(offer_idx);
                        *epoch = epoch.wrapping_add(1);
                        true
                    } else {
                        false
                    }
                };
                if removed {
                    play_sound(&player, Sound::UiButtonClick, 0.45, 0.85);
                    render_session(&server_ref, session_id).await;
                }
            }
            return;
        }

        let Some(storage_slot) = raw_slot_to_storage_slot(raw_slot) else {
            return;
        };

        let storage = player.get_inventory().get_storage_contents();
        let Some(Some(live_item)) = storage.get(storage_slot as usize) else {
            return;
        };

        // Guard against slot-offset mismatches by confirming the clicked item matches live storage.
        if let Some(clicked) = clicked_item {
            let ck = normalize_item_key(&clicked.get_registry_key().await);
            let lk = normalize_item_key(&live_item.get_registry_key().await);
            let cc = clicked.get_count().await;
            let lc = live_item.get_count().await;
            if ck != lk || cc != lc {
                player.send_system_message(
                    rgb_text(
                        tr(
                            cfg.lang,
                            "Inventory out of sync; item was not added.",
                            "Inventory tidak sinkron; item tidak ditambahkan.",
                        ),
                        COLOR_WARN,
                    ),
                    false,
                );
                player.get_inventory().sync();
                return;
            }
        }

        let item_key = normalize_item_key(&live_item.get_registry_key().await);
        if !is_item_allowed_set(&item_key, cfg.block_shulker_boxes, &cfg.blacklisted_set) {
            play_sound(&player, Sound::EntityVillagerNo, 0.55, 1.0);
            player.send_system_message(
                rgb_text(
                    tr(
                        cfg.lang,
                        "This item cannot be traded.",
                        "Item ini tidak dapat ditrade.",
                    ),
                    COLOR_WARN,
                ),
                false,
            );
            return;
        }

        // Toggle off quickly if this storage slot is already offered.
        let (is_committing, already_offered) = STATE
            .lock()
            .ok()
            .and_then(|st| {
                let s = st.sessions.get(&session_id)?;
                if matches!(s.phase, SessionPhase::Committing) {
                    return Some((true, None));
                }
                let side = s.side(&key)?;
                Some((
                    false,
                    side.offers.iter().position(|o| o.storage_slot == storage_slot),
                ))
            })
            .unwrap_or((false, None));
        if is_committing {
            return;
        }
        if let Some(idx) = already_offered {
            let removed = {
                let Ok(mut st) = STATE.lock() else { return };
                let Some(s) = st.sessions.get_mut(&session_id) else {
                    return;
                };
                if matches!(s.phase, SessionPhase::Committing) {
                    return;
                }
                let Some((phase, epoch, own, partner)) = s.split_mut(&key) else {
                    return;
                };
                if idx < own.offers.len() && own.offers[idx].storage_slot == storage_slot {
                    own.offers.remove(idx);
                    own.ready = false;
                    partner.ready = false;
                    *phase = SessionPhase::Negotiating;
                    *epoch = epoch.wrapping_add(1);
                    true
                } else {
                    false
                }
            };
            if removed {
                play_sound(&player, Sound::UiButtonClick, 0.45, 0.85);
                render_session(&server_ref, session_id).await;
            }
            return;
        }

        let offer = match snapshot_item_for_offer(
            storage_slot,
            live_item,
            cfg.block_shulker_boxes,
            &cfg.blacklisted_set,
        )
        .await
        {
            Ok(offer) => offer,
            Err("blacklisted") => {
                play_sound(&player, Sound::EntityVillagerNo, 0.55, 1.0);
                player.send_system_message(
                    rgb_text(
                        tr(
                            cfg.lang,
                            "Container holds a restricted item and cannot be traded.",
                            "Wadah berisi item terlarang dan tidak dapat ditrade.",
                        ),
                        COLOR_WARN,
                    ),
                    false,
                );
                return;
            }
            Err(_) => {
                play_sound(&player, Sound::EntityVillagerNo, 0.55, 1.0);
                player.send_system_message(
                    rgb_text(
                        tr(
                            cfg.lang,
                            "Item data could not be verified.",
                            "Data item tidak dapat diverifikasi.",
                        ),
                        COLOR_WARN,
                    ),
                    false,
                );
                return;
            }
        };

        // Re-check offer presence under lock to handle concurrent double-clicks safely.
        let result = {
            let Ok(mut st) = STATE.lock() else { return };
            let Some(s) = st.sessions.get_mut(&session_id) else {
                return;
            };
            let Some((phase, epoch, own, partner)) = s.split_mut(&key) else {
                return;
            };
            let mut slot_ids: Vec<u32> = own.offers.iter().map(|o| o.storage_slot).collect();
            let res = toggle_offer_slot(
                phase,
                &mut slot_ids,
                &mut own.ready,
                &mut partner.ready,
                storage_slot,
            );
            match res {
                OfferToggleResult::Added => {
                    own.offers.push(offer);
                    *epoch = epoch.wrapping_add(1);
                }
                OfferToggleResult::Removed => {
                    if let Some(pos) = own.offers.iter().position(|o| o.storage_slot == storage_slot)
                    {
                        own.offers.remove(pos);
                    }
                    *epoch = epoch.wrapping_add(1);
                }
                OfferToggleResult::Full | OfferToggleResult::Locked => {}
            }
            res
        };
        match result {
            OfferToggleResult::Added => {
                play_sound(&player, Sound::UiButtonClick, 0.45, 1.15);
                render_session(&server_ref, session_id).await;
            }
            OfferToggleResult::Removed => {
                play_sound(&player, Sound::UiButtonClick, 0.45, 0.85);
                render_session(&server_ref, session_id).await;
            }
            OfferToggleResult::Full => {
                play_sound(&player, Sound::EntityVillagerNo, 0.55, 1.0);
                player.send_system_message(
                    rgb_text(
                        tr(
                            cfg.lang,
                            "Your offer grid is full (16 slots max).",
                            "Slot tawaranmu sudah penuh (maksimal 16 slot).",
                        ),
                        COLOR_WARN,
                    ),
                    false,
                );
            }
            OfferToggleResult::Locked => {}
        }
    }
}

struct InventoryDragHandler;

impl EventHandler<InventoryDragEvent> for InventoryDragHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, InventoryDragEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if is_in_trade(&uuid_key(ev.player.get_id())) {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct InventoryInteractHandler;

impl EventHandler<InventoryInteractEvent> for InventoryInteractHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, InventoryInteractEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if is_in_trade(&uuid_key(ev.player.get_id())) {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct InventoryOpenHandler;

impl EventHandler<InventoryOpenEvent> for InventoryOpenHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, InventoryOpenEvent>) {
        let Ok(mut ev) = event.get() else { return };
        let key = uuid_key(ev.player.get_id());
        if !is_in_trade(&key) {
            return;
        }
        // Allow our own trade GUI transition while blocking external container opens.
        let allowed_self_open = STATE
            .lock()
            .ok()
            .and_then(|st| {
                let sid = st.player_session.get(&key)?;
                let side = st.sessions.get(sid)?.side(&key)?;
                Some(side.opening)
            })
            .unwrap_or(false);
        if !allowed_self_open {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct PlayerInteractHandler;

impl EventHandler<PlayerInteractEvent> for PlayerInteractHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerInteractEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if is_in_trade(&uuid_key(ev.player.get_id())) {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct CommandPreprocessHandler;

impl EventHandler<PlayerCommandPreprocessEvent> for CommandPreprocessHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerCommandPreprocessEvent>) {
        let Ok(mut ev) = event.get() else { return };
        let player_id = ev.player.get_id();
        let key = uuid_key(player_id);
        if !is_in_trade(&key) {
            return;
        }
        if !is_allowed_trade_command(&ev.command) {
            ev.cancelled = true;
            let _ = event.set(ev);
            if let Some(player) = server_ref.get_player_by_uuid(player_id) {
                let lang = current_config().map(|c| c.lang).unwrap_or(Lang::En);
                player.send_system_message(
                    rgb_text(
                        tr(
                            lang,
                            "Commands are disabled during a trade. Use /trade cancel first.",
                            "Perintah dimatikan saat trade berlangsung. Gunakan /trade cancel dulu.",
                        ),
                        COLOR_WARN,
                    ),
                    false,
                );
            }
        }
    }
}

struct EntityPickupItemHandler;

impl EventHandler<EntityPickupItemEvent> for EntityPickupItemHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, EntityPickupItemEvent>) {
        if ACTIVE_TRADE_COUNT.load(Ordering::Relaxed) == 0 {
            return;
        }
        let Ok(mut ev) = event.get() else { return };
        let entity_id = i64::from(ev.entity_id);
        let trading_uuids: Vec<Uuid> = STATE
            .lock()
            .ok()
            .map(|st| {
                st.sessions
                    .values()
                    .flat_map(|s| [s.a.uuid, s.b.uuid])
                    .collect()
            })
            .unwrap_or_default();
        let is_trading_entity = trading_uuids.into_iter().any(|uid| {
            server_ref
                .get_player_by_uuid(uid)
                .is_some_and(|p| i64::from(p.as_entity().get_id()) == entity_id)
        });
        if is_trading_entity {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct DropItemHandler;

impl EventHandler<PlayerDropItemEvent> for DropItemHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerDropItemEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if is_in_trade(&uuid_key(ev.player.get_id())) {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct SwapHandsHandler;

impl EventHandler<PlayerSwapHandsEvent> for SwapHandsHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerSwapHandsEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if is_in_trade(&uuid_key(ev.player.get_id())) {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct InventoryCloseHandler;

impl EventHandler<InventoryCloseEvent> for InventoryCloseHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, InventoryCloseEvent>) {
        let Ok(ev) = event.get() else { return };
        let key = uuid_key(ev.player.get_id());
        let sid_opt = STATE.lock().ok().and_then(|st| {
            let sid = *st.player_session.get(&key)?;
            let side = st.sessions.get(&sid)?.side(&key)?;
            if side.opening {
                return None;
            }
            if ev.window_type.is_some() && ev.window_type != Some(Screen::Generic9x6) {
                return None;
            }
            Some(sid)
        });
        if let Some(sid) = sid_opt {
            let lang = current_config().map(|c| c.lang).unwrap_or(Lang::En);
            cancel_session(
                &server_ref,
                sid,
                &match lang {
                    Lang::En => {
                        format!("Trade cancelled: {} closed the menu.", ev.player.get_name())
                    }
                    Lang::Id => {
                        format!("Trade dibatalkan: {} menutup menu.", ev.player.get_name())
                    }
                },
                Some(key),
            )
            .await;
        }
    }
}

async fn cancel_if_trading(server_ref: &Server, player: &Player, en: &str, id: &str) {
    let key = uuid_key(player.get_id());
    let sid = STATE
        .lock()
        .ok()
        .and_then(|st| st.player_session.get(&key).copied());
    if let Some(sid) = sid {
        let lang = current_config().map(|c| c.lang).unwrap_or(Lang::En);
        cancel_session(server_ref, sid, tr(lang, en, id), None).await;
    }
}

fn prune_incoming_for_key(key: &UuidKey) {
    if let Ok(mut st) = STATE.lock() {
        st.incoming.remove(key);
        for list in st.incoming.values_mut() {
            list.retain(|r| &r.from_key != key);
        }
        st.incoming.retain(|_, list| !list.is_empty());
        // Keep last_request_sent so relogging does not bypass request_cooldown_secs.
        let now = now_unix_secs();
        let cooldown = current_config().map(|c| c.request_cooldown_secs).unwrap_or(60);
        st.last_request_sent
            .retain(|_, &mut last| now.saturating_sub(last) < cooldown);
    }
}

struct LeaveHandler;

impl EventHandler<PlayerLeaveEvent> for LeaveHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerLeaveEvent>) {
        let Ok(ev) = event.get() else { return };
        let key = uuid_key(ev.player.get_id());
        prune_incoming_for_key(&key);
        cancel_if_trading(
            &server_ref,
            &ev.player,
            "Trade cancelled: a player disconnected.",
            "Trade dibatalkan: salah satu pemain keluar.",
        )
        .await;
    }
}

struct KickHandler;

impl EventHandler<PlayerKickEvent> for KickHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerKickEvent>) {
        let Ok(ev) = event.get() else { return };
        let key = uuid_key(ev.player.get_id());
        prune_incoming_for_key(&key);
        cancel_if_trading(
            &server_ref,
            &ev.player,
            "Trade cancelled: a player was kicked.",
            "Trade dibatalkan: salah satu pemain di-kick.",
        )
        .await;
    }
}

struct DeathHandler;

impl EventHandler<PlayerDeathEvent> for DeathHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerDeathEvent>) {
        let Ok(ev) = event.get() else { return };
        cancel_if_trading(
            &server_ref,
            &ev.player,
            "Trade cancelled: a player died.",
            "Trade dibatalkan: salah satu pemain mati.",
        )
        .await;
    }
}

struct WorldChangeHandler;

impl EventHandler<PlayerChangeWorldEvent> for WorldChangeHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerChangeWorldEvent>) {
        let Ok(ev) = event.get() else { return };
        if current_config().is_some_and(|c| c.same_world_only) {
            cancel_if_trading(
                &server_ref,
                &ev.player,
                "Trade cancelled: a player changed worlds.",
                "Trade dibatalkan: salah satu pemain pindah dunia.",
            )
            .await;
        }
    }
}

struct TeleportHandler;

impl EventHandler<PlayerTeleportEvent> for TeleportHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerTeleportEvent>) {
        let Ok(ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let Some(cfg) = current_config() else {
            return;
        };
        let key = uuid_key(ev.player.get_id());
        let partner_id = STATE.lock().ok().and_then(|st| {
            let sid = st.player_session.get(&key)?;
            let s = st.sessions.get(sid)?;
            Some((*sid, if s.a.key == key { s.b.uuid } else { s.a.uuid }))
        });
        let Some((sid, partner_id)) = partner_id else {
            return;
        };
        if let Some(partner) = server_ref.get_player_by_uuid(partner_id) {
            let world = ev.player.get_world().get_id();
            if !within_distance(
                &world,
                ev.to_position,
                &partner.get_world().get_id(),
                partner.get_position(),
                cfg.same_world_only,
                cfg.max_distance,
            ) {
                cancel_session(
                    &server_ref,
                    sid,
                    tr(
                        cfg.lang,
                        "Trade cancelled: moved too far apart.",
                        "Trade dibatalkan: jarak terlalu jauh.",
                    ),
                    None,
                )
                .await;
            }
        }
    }
}

fn build_suggestions(
    req: &SuggestionRequest,
    candidates: impl IntoIterator<Item = String>,
) -> CommandSuggestions {
    let end = (req.cursor as usize).min(req.input.len());
    let start = (req.start as usize).min(end);
    let typed = req
        .input
        .get(start..end)
        .unwrap_or(&req.remaining)
        .trim()
        .to_ascii_lowercase();
    let mut seen = HashSet::new();
    let mut values: Vec<String> = Vec::new();
    for val in candidates {
        let lower = val.to_ascii_lowercase();
        if (typed.is_empty() || lower.starts_with(&typed)) && seen.insert(lower) {
            values.push(val);
        }
    }
    values.sort_by_key(|a| a.to_ascii_lowercase());
    values.truncate(64);
    CommandSuggestions {
        start: req.start,
        length: end.saturating_sub(start) as u32,
        values: values
            .into_iter()
            .map(|value| CommandSuggestion {
                value,
                tooltip: None,
            })
            .collect(),
    }
}

struct TradeOnlineSuggest;
impl CommandSuggestionHandler for TradeOnlineSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        server_ref: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let self_name = sender.get_name();
        let names = server_ref
            .get_all_players()
            .into_iter()
            .map(|p| p.get_name())
            .filter(|n| !n.eq_ignore_ascii_case(&self_name));
        build_suggestions(&request, names)
    }
}

struct TradeIncomingSuggest;
impl CommandSuggestionHandler for TradeIncomingSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        _server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let Some(player) = sender.as_player() else {
            return build_suggestions(&request, std::iter::empty());
        };
        let key = uuid_key(player.get_id());
        let now = now_unix_secs();
        let cooldown = current_config().map(|c| c.request_cooldown_secs).unwrap_or(60);
        let names: Vec<String> = STATE
            .lock()
            .ok()
            .map(|mut st| {
                purge_expired_requests(&mut st, now, cooldown);
                st.incoming
                    .get(&key)
                    .map(|list| list.iter().map(|r| r.from_name.clone()).collect())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        build_suggestions(&request, names)
    }
}

struct NxTradePlugin;

impl Plugin for NxTradePlugin {
    fn new() -> Self {
        Self
    }

    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "nxtrade".into(),
            version: PLUGIN_VERSION.into(),
            authors: vec![PLUGIN_AUTHOR.into()],
            description: "Anti-dupe player-to-player item trading plugin (requires NXCore) by JustSEMI.".into(),
            dependencies: vec!["nxcore".into()],
            permissions: vec!["fs.read.data".into(), "fs.write.data".into()],
        }
    }

    async fn on_load(&self, context: Context) -> Result<()> {
        // Fallback runtime check if the loader does not reject missing metadata dependencies.
        if !context
            .get_server()
            .get_all_permissions()
            .iter()
            .any(|p| p.node.starts_with("nxcore:"))
        {
            return Err(
                "NXTrade requires NXCore (nxcore.wasm). Place nxcore.wasm in plugins/ and restart the server."
                    .to_string(),
            );
        }
        let data_dir = PathBuf::from(context.get_data_folder());
        if let Ok(mut slot) = DATA_DIR.lock() {
            *slot = Some(data_dir.clone());
        }
        match load_or_create_config(&data_dir) {
            Ok(cfg) => {
                if let Ok(mut slot) = CONFIG.lock() {
                    *slot = Arc::new(cfg);
                }
            }
            Err(err) => {
                return Err(format!(
                    "Failed to load NXTrade config.toml (path: {}): {err}",
                    data_dir.display()
                ));
            }
        }

        for (node, description, default) in [
            (PERM_ROOT, "Access /nxtrade root command", PermissionDefault::Allow),
            (PERM_SEND, "Use /trade <player> to send trade requests", PermissionDefault::Allow),
            (PERM_ACCEPT, "Use /trade accept", PermissionDefault::Allow),
            (PERM_DENY, "Use /trade deny", PermissionDefault::Allow),
            (PERM_CANCEL, "Use /trade cancel", PermissionDefault::Allow),
            (PERM_HELP, "Use /trade help and /trade version", PermissionDefault::Allow),
            (PERM_RELOAD, "Use /trade reload", PermissionDefault::Op(PermissionLevel::Two)),
        ] {
            context.register_permission(&Permission {
                node: node.to_string(),
                description: description.to_string(),
                default,
                children: Vec::new(),
            })?;
        }

        let names = vec!["nxtrade".to_string(), "trade".to_string()];
        let accept_target =
            CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                .suggest(TradeIncomingSuggest)
                .execute(TradeAcceptCmd { with_player: true });
        let deny_target =
            CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                .suggest(TradeIncomingSuggest)
                .execute(TradeDenyCmd { with_player: true });
        let send_target =
            CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                .suggest(TradeOnlineSuggest)
                .execute(TradeSendCmd);

        let cmd = Command::new(&names, "Open safe player-to-player trading")
            .then(
                CommandNode::literal("accept")
                    .then(accept_target)
                    .execute(TradeAcceptCmd { with_player: false }),
            )
            .then(
                CommandNode::literal("deny")
                    .then(deny_target)
                    .execute(TradeDenyCmd { with_player: false }),
            )
            .then(CommandNode::literal("cancel").execute(TradeCancelCmd))
            .then(CommandNode::literal("version").execute(TradeVersionCmd))
            .then(CommandNode::literal("ver").execute(TradeVersionCmd))
            .then(CommandNode::literal("help").execute(TradeHelpCmd))
            .then(CommandNode::literal("reload").execute(TradeAdminReloadCmd))
            .then(send_target)
            .execute(TradeHelpCmd);
        context.register_command(cmd, PERM_ROOT.to_string()).await;

        context.register_event_handler::<InventoryClickEvent, _>(
            InventoryClickHandler,
            EventPriority::High,
            true,
        );
        context.register_event_handler::<InventoryDragEvent, _>(
            InventoryDragHandler,
            EventPriority::High,
            true,
        );
        context.register_event_handler::<InventoryInteractEvent, _>(
            InventoryInteractHandler,
            EventPriority::High,
            true,
        );
        context.register_event_handler::<InventoryOpenEvent, _>(
            InventoryOpenHandler,
            EventPriority::High,
            true,
        );
        context.register_event_handler::<PlayerInteractEvent, _>(
            PlayerInteractHandler,
            EventPriority::High,
            true,
        );
        context.register_event_handler::<PlayerCommandPreprocessEvent, _>(
            CommandPreprocessHandler,
            EventPriority::High,
            true,
        );
        context.register_event_handler::<EntityPickupItemEvent, _>(
            EntityPickupItemHandler,
            EventPriority::High,
            true,
        );
        context.register_event_handler::<PlayerDropItemEvent, _>(
            DropItemHandler,
            EventPriority::High,
            true,
        );
        context.register_event_handler::<PlayerSwapHandsEvent, _>(
            SwapHandsHandler,
            EventPriority::High,
            true,
        );
        context.register_event_handler::<InventoryCloseEvent, _>(
            InventoryCloseHandler,
            EventPriority::Normal,
            false,
        );
        context.register_event_handler::<PlayerLeaveEvent, _>(
            LeaveHandler,
            EventPriority::Normal,
            false,
        );
        context.register_event_handler::<PlayerKickEvent, _>(
            KickHandler,
            EventPriority::Normal,
            false,
        );
        context.register_event_handler::<PlayerDeathEvent, _>(
            DeathHandler,
            EventPriority::Normal,
            false,
        );
        context.register_event_handler::<PlayerChangeWorldEvent, _>(
            WorldChangeHandler,
            EventPriority::Normal,
            false,
        );
        context.register_event_handler::<PlayerTeleportEvent, _>(
            TeleportHandler,
            EventPriority::Normal,
            false,
        );

        info!(
            "NXTrade v{PLUGIN_VERSION} by {PLUGIN_AUTHOR} loaded (requires NXCore; anti-dupe read-only GUI). Run /nxtrade help in-game."
        );
        Ok(())
    }

    async fn on_unload(&self, context: Context) -> Result<()> {
        let server_ref = context.get_server();
        let (cleared, player_uuids): (usize, Vec<Uuid>) = if let Ok(mut st) = STATE.lock() {
            let count = st.sessions.len();
            let uuids = st
                .sessions
                .values()
                .flat_map(|s| [s.a.uuid, s.b.uuid])
                .collect();
            st.sessions.clear();
            st.player_session.clear();
            st.incoming.clear();
            st.last_request_sent.clear();
            sync_active_count(&st);
            (count, uuids)
        } else {
            (0, Vec::new())
        };
        for uid in player_uuids {
            if let Some(player) = server_ref.get_player_by_uuid(uid) {
                player.close_inventory().await;
            }
        }
        if cleared > 0 {
            warn!("NXTrade unloaded with {cleared} active session(s) closed and cleared.");
        }
        Ok(())
    }
}

register_plugin!(NxTradePlugin);
