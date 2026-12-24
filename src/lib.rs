mod config;
mod gui;
mod trade;

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use pumpkin_plugin_api::{
    Context, EventHandler, EventPriority, EventRef, Inventory, ItemStack, Plugin,
    PluginMetadata, Result, Screen, Server, TextComponent,
    command::{
        Arg, ArgumentType, Command, CommandError, CommandNode, CommandSender, ConsumedArgs,
        StringType,
    },
    commands::CommandHandler,
    common::{GameMode, RgbColor},
    events::{
        InventoryClickEvent, InventoryCloseEvent, InventoryDragEvent, PlayerChangeWorldEvent,
        PlayerDeathEvent, PlayerDropItemEvent, PlayerKickEvent, PlayerLeaveEvent,
        PlayerSwapHandsEvent, PlayerTeleportEvent,
    },
    host::common::{ClickType, NbtTag, NbtTree},
    host::sounds::{Sound, SoundCategory},
    permission::{Permission, PermissionDefault, PermissionLevel},
    player::Player,
    register_plugin, scheduler,
    uuid::Uuid,
};
use tracing::{info, warn};

use crate::config::{Lang, TradeConfig, load_or_create_config, tr};
use crate::gui::{
    COLOR_ACCENT, COLOR_CREAM, COLOR_DONE, COLOR_MUTED, COLOR_WARN, TradeView, build_trade_slots,
    create_trade_gui,
};
use crate::trade::{
    OWN_OFFER_SLOTS, OfferToggleResult, ReadyChangeResult, SLOT_CANCEL, SLOT_CLEAR, SLOT_READY,
    SessionPhase, clear_offer_slots, format_audit_line, has_unique_slots, is_item_allowed,
    normalize_item_key, plan_transfer_slots, raw_slot_to_storage_slot, set_ready_state,
    toggle_offer_slot, try_begin_commit, within_distance,
};

type UuidKey = (u64, u64);

const PLUGIN_AUTHOR: &str = "JustSEMI";
const PLUGIN_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PLUGIN_BUILD: u32 = 3;
const PERM_USE: &str = "nxtrade:use";
const PERM_ADMIN: &str = "nxtrade:admin";
const MAX_NBT_FP_DEPTH: usize = 64;

struct OfferedItem {
    storage_slot: u32,
    item_key: String,
    count: u32,
    nbt_fp: Vec<u8>,
    nbt_tree: NbtTree,
}

struct TradeSide {
    uuid: Uuid,
    key: UuidKey,
    name: String,
    offers: Vec<OfferedItem>,
    ready: bool,
    gui_inv: Option<Arc<Inventory>>,
}

struct TradeSession {
    phase: SessionPhase,
    countdown_gen: u64,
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

static CONFIG: LazyLock<Mutex<TradeConfig>> =
    LazyLock::new(|| Mutex::new(TradeConfig::default()));
static DATA_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));
static STATE: LazyLock<Mutex<TradeState>> = LazyLock::new(|| Mutex::new(TradeState::new()));
static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

fn current_config() -> TradeConfig {
    CONFIG.lock().map(|c| c.clone()).unwrap_or_default()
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
    TextComponent::text(text).color_rgb(color).italic(false)
}

fn play_sound(player: &Player, sound: Sound, vol: f32, pitch: f32) {
    if current_config().sounds_enabled {
        player.play_sound(sound, SoundCategory::Ui, vol, pitch);
    }
}

fn is_in_trade(key: &UuidKey) -> bool {
    STATE
        .lock()
        .map(|st| st.player_session.contains_key(key))
        .unwrap_or(false)
}

fn nbt_tree_fingerprint(tree: &NbtTree) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(64);
    hash_nbt_node(tree, tree.root, 0, &mut out)?;
    Some(out)
}

fn hash_nbt_node(tree: &NbtTree, idx: u32, depth: usize, out: &mut Vec<u8>) -> Option<()> {
    if depth > MAX_NBT_FP_DEPTH {
        return None;
    }
    let tag = tree.tags.get(idx as usize)?;
    match tag {
        NbtTag::Byte(v) => {
            out.push(1);
            out.push(*v as u8);
        }
        NbtTag::Short(v) => {
            out.push(2);
            out.extend_from_slice(&v.to_le_bytes());
        }
        NbtTag::Int(v) => {
            out.push(3);
            out.extend_from_slice(&v.to_le_bytes());
        }
        NbtTag::Long(v) => {
            out.push(4);
            out.extend_from_slice(&v.to_le_bytes());
        }
        NbtTag::Float(v) => {
            out.push(5);
            out.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        NbtTag::Double(v) => {
            out.push(6);
            out.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        NbtTag::ByteArray(vals) => {
            out.push(7);
            out.extend_from_slice(&(vals.len() as u32).to_le_bytes());
            for v in vals {
                out.push(*v as u8);
            }
        }
        NbtTag::StringTag(s) => {
            out.push(8);
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        NbtTag::ListTag(items) => {
            out.push(9);
            out.extend_from_slice(&(items.len() as u32).to_le_bytes());
            for &child in items {
                hash_nbt_node(tree, child, depth + 1, out)?;
            }
        }
        NbtTag::Compound(entries) => {
            out.push(10);
            let mut sorted: Vec<(&str, u32)> = entries
                .iter()
                .map(|e| (e.key.as_str(), e.value))
                .collect();
            sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));
            out.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
            for (key, child) in sorted {
                out.extend_from_slice(&(key.len() as u32).to_le_bytes());
                out.extend_from_slice(key.as_bytes());
                hash_nbt_node(tree, child, depth + 1, out)?;
            }
        }
        NbtTag::IntArray(vals) => {
            out.push(11);
            out.extend_from_slice(&(vals.len() as u32).to_le_bytes());
            for v in vals {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        NbtTag::LongArray(vals) => {
            out.push(12);
            out.extend_from_slice(&(vals.len() as u32).to_le_bytes());
            for v in vals {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    Some(())
}

fn nbt_contains_blacklisted_item(tree: &NbtTree, blacklist: &[String]) -> bool {
    if blacklist.is_empty() {
        return false;
    }
    let normalized: Vec<String> = blacklist.iter().map(|s| normalize_item_key(s)).collect();
    check_nbt_node_for_blacklist(tree, tree.root, 0, false, &normalized)
}

fn check_nbt_node_for_blacklist(
    tree: &NbtTree,
    idx: u32,
    depth: usize,
    in_container: bool,
    blacklist: &[String],
) -> bool {
    if depth > MAX_NBT_FP_DEPTH {
        return true;
    }
    let Some(tag) = tree.tags.get(idx as usize) else {
        return false;
    };
    match tag {
        NbtTag::ListTag(items) => items
            .iter()
            .any(|&child| check_nbt_node_for_blacklist(tree, child, depth + 1, in_container, blacklist)),
        NbtTag::Compound(entries) => {
            for entry in entries {
                let key = entry.key.as_str();
                if in_container
                    && key == "id"
                    && let Some(NbtTag::StringTag(raw_id)) = tree.tags.get(entry.value as usize)
                {
                    let norm_id = normalize_item_key(raw_id);
                    if blacklist.iter().any(|b| b == &norm_id) {
                        return true;
                    }
                }
                let next_in_container = match key {
                    "minecraft:container"
                    | "container"
                    | "minecraft:bundle_contents"
                    | "bundle_contents"
                    | "Items"
                    | "items" => true,
                    "minecraft:custom_data"
                    | "custom_data"
                    | "minecraft:block_entity_data"
                    | "BlockEntityTag"
                    | "block_entity_data" => false,
                    "item" | "components" | "tag" => in_container,
                    _ => false,
                };
                if check_nbt_node_for_blacklist(
                    tree,
                    entry.value,
                    depth + 1,
                    next_in_container,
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
    blacklist: &[String],
) -> std::result::Result<OfferedItem, &'static str> {
    let item_key = normalize_item_key(&item.get_registry_key().await);
    let count = u32::from(item.get_count().await);
    if item_key.is_empty() || count == 0 {
        return Err("invalid");
    }
    let tree = match item.to_nbt().await {
        Ok(Some(tree)) => tree,
        _ => return Err("invalid"),
    };
    if nbt_contains_blacklisted_item(&tree, blacklist) {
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
        nbt_tree: tree,
    })
}

async fn verify_item_matches(item: &ItemStack, item_key: &str, count: u32, nbt_fp: &[u8]) -> Option<ItemStack> {
    let live_key = normalize_item_key(&item.get_registry_key().await);
    let live_count = u32::from(item.get_count().await);
    if live_key != item_key || live_count != count {
        return None;
    }
    let tree = match item.to_nbt().await {
        Ok(Some(tree)) => tree,
        _ => return None,
    };
    if nbt_tree_fingerprint(&tree)? != nbt_fp {
        return None;
    }
    Some(item.clone().await)
}

fn append_audit_log(line: &str) {
    let Some(dir) = current_data_dir() else {
        return;
    };
    let path = dir.join("trade.log");
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut file) => {
            if let Err(err) = file.write_all(line.as_bytes()) {
                warn!("failed to write trade.log: {err}");
            }
        }
        Err(err) => warn!("failed to open trade.log: {err}"),
    }
}

fn purge_expired_requests(st: &mut TradeState, now: u64) {
    st.incoming.retain(|_, list| {
        list.retain(|r| r.expires_at > now);
        !list.is_empty()
    });
}

fn validate_pair_conditions(
    a: &Player,
    b: &Player,
    cfg: &TradeConfig,
) -> Option<&'static str> {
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

async fn render_session(server_ref: &Server, session_id: u64) {
    let cfg = current_config();
    let snap = {
        let Ok(st) = STATE.lock() else { return };
        let Some(s) = st.sessions.get(&session_id) else {
            return;
        };
        let trees_a: Vec<NbtTree> = s.a.offers.iter().map(|o| o.nbt_tree.clone()).collect();
        let trees_b: Vec<NbtTree> = s.b.offers.iter().map(|o| o.nbt_tree.clone()).collect();
        (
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
    let (phase, id_a, name_a, ready_a, inv_a, id_b, name_b, ready_b, inv_b, trees_a, trees_b) = snap;

    let prev_a: Vec<ItemStack> = trees_a.iter().filter_map(ItemStack::from_nbt).collect();
    let prev_b: Vec<ItemStack> = trees_b.iter().filter_map(ItemStack::from_nbt).collect();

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
        inv.set_all_items(build_trade_slots(&view).await).await;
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
        inv.set_all_items(build_trade_slots(&view).await).await;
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
        let s = st.sessions.remove(&session_id).expect("checked above");
        st.player_session.remove(&s.a.key);
        st.player_session.remove(&s.b.key);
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
                let cfg = current_config();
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
                render_session(&server_ref, session_id).await;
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
    inv_a: &Inventory,
    cleared_a: Vec<(u32, ItemStack)>,
    inv_b: &Inventory,
    cleared_b: Vec<(u32, ItemStack)>,
    player_a: &Player,
    player_b: &Player,
) {
    for (slot, item) in cleared_a {
        inv_a.set_item(slot, Some(item)).await;
    }
    for (slot, item) in cleared_b {
        inv_b.set_item(slot, Some(item)).await;
    }
    player_a.get_inventory().sync();
    player_b.get_inventory().sync();
}

async fn commit_session(server_ref: &Server, session_id: u64) {
    let cfg = current_config();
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
                .map(|o| (o.storage_slot, o.item_key.clone(), o.count, o.nbt_fp.clone()))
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

    // Re-verify every offered slot live against its canonical NBT fingerprint before clearing anything.
    let mut verified_a: Vec<(u32, ItemStack, String)> = Vec::with_capacity(offers_a.len());
    for (slot, item_key, count, nbt_fp) in &offers_a {
        let Some(Some(live)) = storage_a.get(*slot as usize) else {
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
        let Some(fresh) = verify_item_matches(live, item_key, *count, nbt_fp).await else {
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
        verified_a.push((*slot, fresh, format!("{item_key}x{count}")));
    }

    let mut verified_b: Vec<(u32, ItemStack, String)> = Vec::with_capacity(offers_b.len());
    for (slot, item_key, count, nbt_fp) in &offers_b {
        let Some(Some(live)) = storage_b.get(*slot as usize) else {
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
        let Some(fresh) = verify_item_matches(live, item_key, *count, nbt_fp).await else {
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
        verified_b.push((*slot, fresh, format!("{item_key}x{count}")));
    }

    // Clear both sides first and confirm each slot is empty before awarding anything.
    let inv_a = pinv_a.as_inventory();
    let inv_b = pinv_b.as_inventory();
    let mut cleared_a: Vec<(u32, ItemStack)> = Vec::with_capacity(verified_a.len());
    let mut cleared_b: Vec<(u32, ItemStack)> = Vec::with_capacity(verified_b.len());
    let mut summary_a = Vec::with_capacity(verified_a.len());
    let mut summary_b = Vec::with_capacity(verified_b.len());

    for (slot, item, summary) in verified_a {
        inv_a.set_item(slot, None).await;
        if inv_a.get_item(slot).is_some() {
            warn!("NXTrade rollback: failed clearing slot {slot} for {name_a}");
            rollback_cleared(&inv_a, cleared_a, &inv_b, cleared_b, &player_a, &player_b).await;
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
        cleared_a.push((slot, item));
        summary_a.push(summary);
    }

    for (slot, item, summary) in verified_b {
        inv_b.set_item(slot, None).await;
        if inv_b.get_item(slot).is_some() {
            warn!("NXTrade rollback: failed clearing slot {slot} for {name_b}");
            rollback_cleared(&inv_a, cleared_a, &inv_b, cleared_b, &player_a, &player_b).await;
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
        cleared_b.push((slot, item));
        summary_b.push(summary);
    }

    for (dest_slot, (_, item)) in dest_a.into_iter().zip(cleared_b.into_iter()) {
        inv_a.set_item(dest_slot, Some(item)).await;
    }
    for (dest_slot, (_, item)) in dest_b.into_iter().zip(cleared_a.into_iter()) {
        inv_b.set_item(dest_slot, Some(item)).await;
    }
    pinv_a.sync();
    pinv_b.sync();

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
    for (player, received) in [(&player_a, &summary_b), (&player_b, &summary_a)] {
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
    let cfg = current_config();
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
                a: TradeSide {
                    uuid: player_a.get_id(),
                    key: key_a,
                    name: name_a.clone(),
                    offers: Vec::new(),
                    ready: false,
                    gui_inv: None,
                },
                b: TradeSide {
                    uuid: player_b.get_id(),
                    key: key_b,
                    name: name_b.clone(),
                    offers: Vec::new(),
                    ready: false,
                    gui_inv: None,
                },
            },
        );
        st.player_session.insert(key_a, session_id);
        st.player_session.insert(key_b, session_id);
    }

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
        let cfg = current_config();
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
                tr(cfg.lang, "You cannot trade with yourself.", "Tidak bisa trade dengan diri sendiri."),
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
            purge_expired_requests(&mut st, now);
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
                        tr(cfg.lang, "Wait before sending another request:", "Tunggu sebelum mengirim permintaan lagi:")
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
                expires_at: now + cfg.request_timeout_secs,
            });
            st.last_request_sent.insert(from_key, now);
        }

        let timeout = cfg.request_timeout_secs;
        let from_name = player.get_name();
        let to_name = target.get_name();
        player.send_system_message(
            rgb_text(
                &match cfg.lang {
                    Lang::En => format!("Trade request sent to {to_name} (expires in {timeout}s)."),
                    Lang::Id => format!("Permintaan trade dikirim ke {to_name} (kadaluarsa {timeout}d)."),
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
        let cfg = current_config();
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
            purge_expired_requests(&mut st, now_unix_secs());
            if st.player_session.contains_key(&to_key) {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(cfg.lang, "You are already in a trade.", "Kamu sedang berada dalam trade."),
                    COLOR_WARN,
                )));
            }
            let Some(list) = st.incoming.get(&to_key) else {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(cfg.lang, "No pending trade request.", "Tidak ada permintaan trade."),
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
                    tr(cfg.lang, "No matching trade request.", "Permintaan trade tidak ditemukan."),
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
                tr(cfg.lang, "That player is no longer online.", "Pemain tersebut sudah keluar."),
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
            purge_expired_requests(&mut st, now_unix_secs());
            if st.player_session.contains_key(&to_key) || st.player_session.contains_key(&from_key) {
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
                    tr(cfg.lang, "No pending trade request.", "Tidak ada permintaan trade."),
                    COLOR_WARN,
                )));
            };
            let Some(idx) = list.iter().position(|r| r.from_key == from_key) else {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(cfg.lang, "No matching trade request.", "Permintaan trade tidak ditemukan."),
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
        let cfg = current_config();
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
            purge_expired_requests(&mut st, now_unix_secs());
            let Some(list) = st.incoming.get_mut(&to_key) else {
                return Err(CommandError::CommandFailed(rgb_text(
                    tr(cfg.lang, "No pending trade request.", "Tidak ada permintaan trade."),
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
                    tr(cfg.lang, "No matching trade request.", "Permintaan trade tidak ditemukan."),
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
        let cfg = current_config();
        let Some(player) = sender.as_player() else {
            return Err(CommandError::CommandFailed(rgb_text(
                tr(cfg.lang, "Players only.", "Hanya untuk pemain."),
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
                &match cfg.lang {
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
            tr(cfg.lang, "Pending trade request cancelled.", "Permintaan trade dibatalkan.")
        } else {
            tr(cfg.lang, "No active trade or outgoing request.", "Tidak ada trade atau permintaan aktif.")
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
        let cfg = current_config();
        sender.send_message(
            TextComponent::text(&format!("NXTrade v{PLUGIN_VERSION} (build {PLUGIN_BUILD})"))
                .color_rgb(COLOR_ACCENT)
                .bold(true)
                .italic(false)
                .add_child(rgb_text(&format!(" by {PLUGIN_AUTHOR}"), COLOR_CREAM)),
        );
        sender.send_message(rgb_text(
            tr(
                cfg.lang,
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
        let cfg = current_config();
        sender.send_message(
            TextComponent::text(&format!("NXTrade v{PLUGIN_VERSION} (build {PLUGIN_BUILD})"))
                .color_rgb(COLOR_ACCENT)
                .bold(true)
                .italic(false),
        );
        let lines = match cfg.lang {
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
        if sender.is_console() || sender.has_permission(PERM_ADMIN.to_string()).await {
            sender.send_message(rgb_text("/nxtrade admin reload", COLOR_MUTED));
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
        if !sender.is_console() && !sender.has_permission(PERM_ADMIN.to_string()).await {
            return Err(CommandError::PermissionDenied);
        }
        let lang = current_config().lang;
        let Some(dir) = current_data_dir() else {
            return Err(CommandError::CommandFailed(rgb_text(
                tr(lang, "Plugin data folder is not available.", "Folder data plugin belum tersedia."),
                COLOR_WARN,
            )));
        };
        match load_or_create_config(&dir) {
            Ok(cfg) => {
                if let Ok(mut slot) = CONFIG.lock() {
                    *slot = cfg.clone();
                }
                sender.send_message(rgb_text(
                    tr(cfg.lang, "NXTrade config.toml reloaded.", "config.toml NXTrade dimuat ulang."),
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
        let cfg = current_config();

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
                    let res = set_ready_state(
                        phase,
                        &mut own.ready,
                        partner.ready,
                        cfg.countdown_secs,
                    );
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
        if !is_item_allowed(&item_key, cfg.block_shulker_boxes, &cfg.blacklisted_items) {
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
                let side = if s.a.key == key { &s.a } else { &s.b };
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

        let offer = match snapshot_item_for_offer(storage_slot, live_item, &cfg.blacklisted_items).await {
            Ok(offer) => offer,
            Err("blacklisted") => {
                play_sound(&player, Sound::EntityVillagerNo, 0.55, 1.0);
                player.send_system_message(
                    rgb_text(
                        tr(
                            cfg.lang,
                            "Container holds a blacklisted item and cannot be traded.",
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
            if res == OfferToggleResult::Added {
                own.offers.push(offer);
                *epoch = epoch.wrapping_add(1);
            }
            res
        };
        match result {
            OfferToggleResult::Added => {
                play_sound(&player, Sound::UiButtonClick, 0.45, 1.15);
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
            OfferToggleResult::Removed | OfferToggleResult::Locked => {}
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
        let sid = STATE
            .lock()
            .ok()
            .and_then(|st| st.player_session.get(&key).copied());
        if let Some(sid) = sid {
            let cfg = current_config();
            cancel_session(
                &server_ref,
                sid,
                &match cfg.lang {
                    Lang::En => format!("Trade cancelled: {} closed the menu.", ev.player.get_name()),
                    Lang::Id => format!("Trade dibatalkan: {} menutup menu.", ev.player.get_name()),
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
        let cfg = current_config();
        cancel_session(server_ref, sid, tr(cfg.lang, en, id), None).await;
    }
}

struct LeaveHandler;

impl EventHandler<PlayerLeaveEvent> for LeaveHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerLeaveEvent>) {
        let Ok(ev) = event.get() else { return };
        let key = uuid_key(ev.player.get_id());
        if let Ok(mut st) = STATE.lock() {
            st.incoming.remove(&key);
            for list in st.incoming.values_mut() {
                list.retain(|r| r.from_key != key);
            }
            st.incoming.retain(|_, list| !list.is_empty());
            st.last_request_sent.remove(&key);
        }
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
        if current_config().same_world_only {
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
        let cfg = current_config();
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
        let data_dir = PathBuf::from(context.get_data_folder());
        if let Ok(mut slot) = DATA_DIR.lock() {
            *slot = Some(data_dir.clone());
        }
        match load_or_create_config(&data_dir) {
            Ok(cfg) => {
                if let Ok(mut slot) = CONFIG.lock() {
                    *slot = cfg;
                }
            }
            Err(err) => warn!("{err} (path: {}); using default config.", data_dir.display()),
        }

        context.register_permission(&Permission {
            node: PERM_USE.to_string(),
            description: "Send and accept NXTrade item trades".to_string(),
            default: PermissionDefault::Allow,
            children: Vec::new(),
        })?;
        context.register_permission(&Permission {
            node: PERM_ADMIN.to_string(),
            description: "Reload NXTrade config".to_string(),
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: Vec::new(),
        })?;

        let names = vec!["nxtrade".to_string(), "trade".to_string()];
        let accept_target =
            CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                .execute(TradeAcceptCmd { with_player: true });
        let deny_target =
            CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                .execute(TradeDenyCmd { with_player: true });
        let send_target =
            CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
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
            .then(
                CommandNode::literal("admin")
                    .then(CommandNode::literal("reload").execute(TradeAdminReloadCmd)),
            )
            .then(send_target)
            .execute(TradeHelpCmd);
        context.register_command(cmd, PERM_USE.to_string()).await;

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
            "NXTrade v{PLUGIN_VERSION} (build {PLUGIN_BUILD}) by {PLUGIN_AUTHOR} loaded (requires NXCore; anti-dupe read-only GUI). Run /nxtrade help in-game."
        );
        Ok(())
    }

    async fn on_unload(&self, _context: Context) -> Result<()> {
        let cleared = if let Ok(mut st) = STATE.lock() {
            let count = st.sessions.len();
            st.sessions.clear();
            st.player_session.clear();
            st.incoming.clear();
            st.last_request_sent.clear();
            count
        } else {
            0
        };
        if cleared > 0 {
            warn!("NXTrade unloaded with {cleared} active session(s) cleared.");
        }
        Ok(())
    }
}

register_plugin!(NxTradePlugin);
