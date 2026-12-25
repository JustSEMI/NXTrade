use std::collections::HashSet;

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

#[cfg(test)]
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

pub fn is_item_allowed_set(
    normalized_item_key: &str,
    block_shulkers: bool,
    blacklist: &HashSet<String>,
) -> bool {
    if normalized_item_key.is_empty() || normalized_item_key == "air" {
        return false;
    }
    if block_shulkers && is_shulker_box(normalized_item_key) {
        return false;
    }
    !blacklist.contains(normalized_item_key)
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
    let mut mask = 0u64;
    for &slot in outgoing_slots.iter().chain(empty_slots.iter()) {
        if (slot as usize) < PLAYER_STORAGE_SLOTS {
            mask |= 1u64 << slot;
        }
    }
    if (mask.count_ones() as usize) < incoming_count {
        return None;
    }
    let mut out = Vec::with_capacity(incoming_count);
    for slot in 0..PLAYER_STORAGE_SLOTS as u32 {
        if (mask & (1u64 << slot)) != 0 {
            out.push(slot);
            if out.len() == incoming_count {
                break;
            }
        }
    }
    Some(out)
}

pub fn has_unique_slots(slots: &[u32]) -> bool {
    let mut seen = 0u64;
    for &slot in slots {
        if (slot as usize) >= PLAYER_STORAGE_SLOTS {
            return false;
        }
        let bit = 1u64 << slot;
        if (seen & bit) != 0 {
            return false;
        }
        seen |= bit;
    }
    true
}

fn sanitize_audit_field(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if matches!(c, '\n' | '\r' | '\t') || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect()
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
        items_a
            .iter()
            .map(|s| sanitize_audit_field(s))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let list_b = if items_b.is_empty() {
        "none".to_string()
    } else {
        items_b
            .iter()
            .map(|s| sanitize_audit_field(s))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "{unix_secs}\t{}({}) [{list_a}] <-> {}({}) [{list_b}]\n",
        sanitize_audit_field(name_a),
        sanitize_audit_field(uuid_a),
        sanitize_audit_field(name_b),
        sanitize_audit_field(uuid_b),
    )
}

pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Sha256 {
    pub const fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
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

        let set: HashSet<String> = blacklist.into_iter().collect();
        assert!(is_item_allowed_set("diamond", true, &set));
        assert!(!is_item_allowed_set("bedrock", false, &set));
        assert!(!is_item_allowed_set("red_shulker_box", true, &set));
    }

    #[test]
    fn audit_line_sanitizes_control_chars() {
        let line = format_audit_line(
            123,
            "Al\nice\t\r",
            "00\n01",
            &["diam\nondx1".to_string()],
            "Bob",
            "0002",
            &[],
        );
        assert_eq!(line.matches('\n').count(), 1);
        assert!(line.ends_with('\n'));
        assert!(!line.contains('\r'));
        assert_eq!(line.matches('\t').count(), 1);
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        let hex = |bytes: [u8; 32]| {
            let mut s = String::with_capacity(64);
            for b in bytes {
                s.push_str(&format!("{b:02x}"));
            }
            s
        };
        let hash = |msg: &[u8]| {
            let mut h = Sha256::new();
            h.update(msg);
            hex(h.finalize())
        };
        assert_eq!(
            hash(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hash(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hash(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }
}
