pub const GUI_SLOTS: usize = 54;
pub const MAX_OFFER_SLOTS: usize = 16;
pub const PLAYER_STORAGE_SLOTS: usize = 36;

pub const SLOT_HEADER_SELF: u32 = 0;
pub const SELF_STATUS_SLOTS: [u32; 3] = [1, 2, 3];
pub const SLOT_HEADER_TIMER: u32 = 4;
pub const PARTNER_STATUS_SLOTS: [u32; 3] = [5, 6, 7];
pub const SLOT_HEADER_PARTNER: u32 = 8;

pub const DIVIDER_SLOTS: [u32; 4] = [13, 22, 31, 40];
pub const OWN_OFFER_SLOTS: [u32; MAX_OFFER_SLOTS] = [
    9, 10, 11, 12, 18, 19, 20, 21, 27, 28, 29, 30, 36, 37, 38, 39,
];
pub const PARTNER_OFFER_SLOTS: [u32; MAX_OFFER_SLOTS] = [
    14, 15, 16, 17, 23, 24, 25, 26, 32, 33, 34, 35, 41, 42, 43, 44,
];

pub const SLOT_READY: u32 = 45;
pub const SLOT_CLEAR: u32 = 46;
pub const SLOT_HELP: u32 = 48;
pub const SLOT_CANCEL: u32 = 49;
pub const SLOT_PARTNER_READY: u32 = 53;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPhase {
    Negotiating,
    Countdown(u8),
    Committing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferToggleResult {
    Added,
    Removed,
    Full,
    Locked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadyChangeResult {
    Updated,
    StartCountdown,
    CancelCountdown,
    Locked,
}

pub fn normalize_item_key(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    lower.strip_prefix("minecraft:").unwrap_or(&lower).to_string()
}

pub fn is_shulker_box(item_key: &str) -> bool {
    let norm = normalize_item_key(item_key);
    norm == "shulker_box" || norm.ends_with("_shulker_box")
}

pub fn is_item_allowed(item_key: &str, block_shulkers: bool, blacklist: &[String]) -> bool {
    let norm = normalize_item_key(item_key);
    if norm.is_empty() || norm == "air" {
        return false;
    }
    if block_shulkers && is_shulker_box(&norm) {
        return false;
    }
    !blacklist.iter().any(|entry| normalize_item_key(entry) == norm)
}

// Generic 9x6 player inventory mapping: raw 54..=80 -> storage 9..=35, raw 81..=89 -> hotbar 0..=8.
pub fn raw_slot_to_storage_slot(raw_slot: i16) -> Option<u32> {
    if (54..=80).contains(&raw_slot) {
        Some((raw_slot - 45) as u32)
    } else if (81..=89).contains(&raw_slot) {
        Some((raw_slot - 81) as u32)
    } else {
        None
    }
}

pub fn within_distance(
    world_a: &str,
    pos_a: (f64, f64, f64),
    world_b: &str,
    pos_b: (f64, f64, f64),
    same_world_only: bool,
    max_distance: f64,
) -> bool {
    if same_world_only && world_a != world_b {
        return false;
    }
    if max_distance <= 0.0 || world_a != world_b {
        return !same_world_only || world_a == world_b;
    }
    let dx = pos_a.0 - pos_b.0;
    let dy = pos_a.1 - pos_b.1;
    let dz = pos_a.2 - pos_b.2;
    (dx * dx + dy * dy + dz * dz) <= max_distance * max_distance
}

pub fn toggle_offer_slot(
    phase: &mut SessionPhase,
    own_slots: &mut Vec<u32>,
    own_ready: &mut bool,
    partner_ready: &mut bool,
    storage_slot: u32,
) -> OfferToggleResult {
    if matches!(*phase, SessionPhase::Committing) {
        return OfferToggleResult::Locked;
    }
    if let Some(pos) = own_slots.iter().position(|&s| s == storage_slot) {
        own_slots.remove(pos);
        *own_ready = false;
        *partner_ready = false;
        *phase = SessionPhase::Negotiating;
        return OfferToggleResult::Removed;
    }
    if own_slots.len() >= MAX_OFFER_SLOTS {
        return OfferToggleResult::Full;
    }
    own_slots.push(storage_slot);
    *own_ready = false;
    *partner_ready = false;
    *phase = SessionPhase::Negotiating;
    OfferToggleResult::Added
}

pub fn clear_offer_slots(
    phase: &mut SessionPhase,
    own_slots: &mut Vec<u32>,
    own_ready: &mut bool,
    partner_ready: &mut bool,
) -> bool {
    if matches!(*phase, SessionPhase::Committing) {
        return false;
    }
    let changed = !own_slots.is_empty() || *own_ready || *partner_ready;
    own_slots.clear();
    *own_ready = false;
    *partner_ready = false;
    *phase = SessionPhase::Negotiating;
    changed
}

pub fn set_ready_state(
    phase: &mut SessionPhase,
    own_ready: &mut bool,
    partner_ready: bool,
    countdown_secs: u8,
) -> ReadyChangeResult {
    if matches!(*phase, SessionPhase::Committing) {
        return ReadyChangeResult::Locked;
    }
    let was_countdown = matches!(*phase, SessionPhase::Countdown(_));
    *own_ready = !*own_ready;
    if *own_ready && partner_ready {
        *phase = SessionPhase::Countdown(countdown_secs.max(1));
        ReadyChangeResult::StartCountdown
    } else {
        *phase = SessionPhase::Negotiating;
        if was_countdown {
            ReadyChangeResult::CancelCountdown
        } else {
            ReadyChangeResult::Updated
        }
    }
}

pub fn try_begin_commit(phase: &mut SessionPhase) -> bool {
    match *phase {
        SessionPhase::Countdown(0) => {
            *phase = SessionPhase::Committing;
            true
        }
        _ => false,
    }
}

// Reserves dedicated empty slots (including slots freed by outgoing items) so items never drop.
pub fn plan_transfer_slots(
    empty_slots: &[u32],
    outgoing_slots: &[u32],
    incoming_count: usize,
) -> Option<Vec<u32>> {
    if incoming_count == 0 {
        return Some(Vec::new());
    }
    let mut usable: Vec<u32> = Vec::with_capacity(empty_slots.len() + outgoing_slots.len());
    for &slot in outgoing_slots.iter().chain(empty_slots.iter()) {
        if (slot as usize) < PLAYER_STORAGE_SLOTS && !usable.contains(&slot) {
            usable.push(slot);
        }
    }
    usable.sort_unstable();
    if usable.len() < incoming_count {
        None
    } else {
        usable.truncate(incoming_count);
        Some(usable)
    }
}

pub fn has_unique_slots(slots: &[u32]) -> bool {
    for (i, &a) in slots.iter().enumerate() {
        if (a as usize) >= PLAYER_STORAGE_SLOTS {
            return false;
        }
        if slots[i + 1..].contains(&a) {
            return false;
        }
    }
    true
}

pub fn format_audit_line(
    unix_secs: u64,
    name_a: &str,
    uuid_a: &str,
    items_a: &[String],
    name_b: &str,
    uuid_b: &str,
    items_b: &[String],
) -> String {
    let list_a = if items_a.is_empty() {
        "none".to_string()
    } else {
        items_a.join(", ")
    };
    let list_b = if items_b.is_empty() {
        "none".to_string()
    } else {
        items_b.join(", ")
    };
    format!(
        "{unix_secs}\t{name_a}({uuid_a}) [{list_a}] <-> {name_b}({uuid_b}) [{list_b}]\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn gui_slots_are_disjoint_and_in_bounds() {
        let mut all = BTreeSet::new();
        for s in OWN_OFFER_SLOTS
            .into_iter()
            .chain(PARTNER_OFFER_SLOTS)
            .chain(DIVIDER_SLOTS)
            .chain(SELF_STATUS_SLOTS)
            .chain(PARTNER_STATUS_SLOTS)
            .chain([
                SLOT_HEADER_SELF,
                SLOT_HEADER_TIMER,
                SLOT_HEADER_PARTNER,
                SLOT_READY,
                SLOT_CLEAR,
                SLOT_HELP,
                SLOT_CANCEL,
                SLOT_PARTNER_READY,
            ])
        {
            assert!((s as usize) < GUI_SLOTS);
            assert!(all.insert(s), "duplicate slot {s}");
        }
    }

    #[test]
    fn raw_slot_mapping_matches_generic_9x6() {
        assert_eq!(raw_slot_to_storage_slot(53), None);
        assert_eq!(raw_slot_to_storage_slot(54), Some(9));
        assert_eq!(raw_slot_to_storage_slot(80), Some(35));
        assert_eq!(raw_slot_to_storage_slot(81), Some(0));
        assert_eq!(raw_slot_to_storage_slot(89), Some(8));
        assert_eq!(raw_slot_to_storage_slot(90), None);
    }

    #[test]
    fn offer_mutation_resets_ready_and_blocks_duplicate_slots() {
        let mut phase = SessionPhase::Negotiating;
        let mut slots = Vec::new();
        let mut r_a = false;
        let mut r_b = false;

        assert_eq!(
            toggle_offer_slot(&mut phase, &mut slots, &mut r_a, &mut r_b, 5),
            OfferToggleResult::Added
        );
        assert_eq!(
            set_ready_state(&mut phase, &mut r_a, r_b, 3),
            ReadyChangeResult::Updated
        );
        assert_eq!(
            set_ready_state(&mut phase, &mut r_b, r_a, 3),
            ReadyChangeResult::StartCountdown
        );
        assert_eq!(phase, SessionPhase::Countdown(3));

        // Toggling an existing offered slot removes it and cancels countdown + both readies.
        assert_eq!(
            toggle_offer_slot(&mut phase, &mut slots, &mut r_a, &mut r_b, 5),
            OfferToggleResult::Removed
        );
        assert_eq!(phase, SessionPhase::Negotiating);
        assert!(!r_a && !r_b);

        for s in 0..MAX_OFFER_SLOTS as u32 {
            assert_eq!(
                toggle_offer_slot(&mut phase, &mut slots, &mut r_a, &mut r_b, s),
                OfferToggleResult::Added
            );
        }
        assert_eq!(
            toggle_offer_slot(&mut phase, &mut slots, &mut r_a, &mut r_b, 20),
            OfferToggleResult::Full
        );
        assert!(has_unique_slots(&slots));
        assert!(!has_unique_slots(&[1, 1]));
        assert!(!has_unique_slots(&[36]));
    }

    #[test]
    fn commit_transition_is_single_shot() {
        let mut phase = SessionPhase::Negotiating;
        assert!(!try_begin_commit(&mut phase));
        phase = SessionPhase::Countdown(1);
        assert!(!try_begin_commit(&mut phase));
        phase = SessionPhase::Countdown(0);
        assert!(try_begin_commit(&mut phase));
        assert_eq!(phase, SessionPhase::Committing);
        assert!(!try_begin_commit(&mut phase));
        let mut slots = vec![0];
        let (mut ra, mut rb) = (true, true);
        assert_eq!(
            toggle_offer_slot(&mut phase, &mut slots, &mut ra, &mut rb, 1),
            OfferToggleResult::Locked
        );
        assert!(!clear_offer_slots(&mut phase, &mut slots, &mut ra, &mut rb));
        assert_eq!(
            set_ready_state(&mut phase, &mut ra, rb, 3),
            ReadyChangeResult::Locked
        );
    }

    #[test]
    fn capacity_and_slot_planner_never_overflow() {
        assert_eq!(plan_transfer_slots(&[], &[3, 5], 2), Some(vec![3, 5]));
        assert_eq!(plan_transfer_slots(&[], &[3], 2), None);
        assert_eq!(plan_transfer_slots(&[1, 2, 2], &[2, 4], 3), Some(vec![1, 2, 4]));
        assert_eq!(plan_transfer_slots(&[], &[], 0), Some(vec![]));
        assert_eq!(plan_transfer_slots(&[36], &[], 1), None);
    }

    #[test]
    fn item_filter_and_distance_work() {
        let blacklist = vec!["bedrock".to_string(), "command_block".to_string()];
        assert!(is_item_allowed("minecraft:diamond", true, &blacklist));
        assert!(!is_item_allowed("minecraft:bedrock", false, &blacklist));
        assert!(!is_item_allowed("minecraft:white_shulker_box", true, &blacklist));
        assert!(is_item_allowed("minecraft:shulker_box", false, &blacklist));
        assert!(!is_item_allowed("air", false, &blacklist));

        assert!(within_distance(
            "overworld",
            (0.0, 64.0, 0.0),
            "overworld",
            (10.0, 64.0, 0.0),
            true,
            16.0
        ));
        assert!(!within_distance(
            "overworld",
            (0.0, 64.0, 0.0),
            "the_nether",
            (0.0, 64.0, 0.0),
            true,
            16.0
        ));
        assert!(!within_distance(
            "overworld",
            (0.0, 64.0, 0.0),
            "overworld",
            (20.0, 64.0, 0.0),
            true,
            16.0
        ));
    }
}
