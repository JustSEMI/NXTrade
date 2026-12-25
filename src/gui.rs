use pumpkin_plugin_api::{
    Inventory, ItemStack, ItemStackExt, Screen,
    common::RgbColor,
    gui::Gui,
    text::TextComponent,
};

use crate::config::{Lang, tr};
use crate::trade::{
    DIVIDER_SLOTS, GUI_SLOTS, OWN_OFFER_SLOTS, PARTNER_OFFER_SLOTS, PARTNER_STATUS_SLOTS,
    SELF_STATUS_SLOTS, SLOT_CANCEL, SLOT_CLEAR, SLOT_HEADER_PARTNER, SLOT_HEADER_SELF,
    SLOT_HEADER_TIMER, SLOT_HELP, SLOT_PARTNER_READY, SLOT_READY, SessionPhase,
};

pub const TITLE_CHARCOAL: RgbColor = RgbColor { r: 0x35, g: 0x31, b: 0x2C };
pub const COLOR_CREAM: RgbColor = RgbColor { r: 0xF4, g: 0xF2, b: 0xF8 };
pub const COLOR_ACCENT: RgbColor = RgbColor { r: 0xB7, g: 0x84, b: 0xF7 };
pub const COLOR_DONE: RgbColor = RgbColor { r: 0x86, g: 0xE0, b: 0xA3 };
pub const COLOR_MUTED: RgbColor = RgbColor { r: 0x9C, g: 0x94, b: 0xA8 };
pub const COLOR_WARN: RgbColor = RgbColor { r: 0xF2, g: 0x7D, b: 0x8F };

fn rgb_text(text: &str, color: RgbColor) -> TextComponent {
    TextComponent::text(text).color_rgb(color).italic(false)
}

async fn ui_item(key: &str, count: u8, name: TextComponent, lore: Vec<TextComponent>) -> ItemStack {
    let item = ItemStack::of(key, count.max(1));
    item.set_custom_name(Some(name)).await;
    if !lore.is_empty() {
        item.set_lore(lore).await;
    }
    item
}

async fn pane(key: &str, label: &str) -> ItemStack {
    let item = ItemStack::of(key, 1);
    item.set_custom_name(Some(rgb_text(label, COLOR_MUTED)))
        .await;
    item
}

pub struct TradeView<'a> {
    pub lang: Lang,
    pub self_name: &'a str,
    pub partner_name: &'a str,
    pub self_ready: bool,
    pub partner_ready: bool,
    pub phase: SessionPhase,
    pub self_previews: &'a [Option<ItemStack>],
    pub partner_previews: &'a [Option<ItemStack>],
}

pub async fn build_timer_slot(lang: Lang, phase: SessionPhase) -> ItemStack {
    let (timer_key, timer_count, timer_title, timer_lore) = match phase {
        SessionPhase::Negotiating => (
            "clock",
            1u8,
            rgb_text(tr(lang, "Reviewing Offers", "Meninjau Tawaran"), COLOR_ACCENT),
            vec![rgb_text(
                tr(
                    lang,
                    "Both players must press Ready.",
                    "Kedua pemain harus menekan Siap.",
                ),
                COLOR_MUTED,
            )],
        ),
        SessionPhase::Countdown(secs) => (
            "clock",
            secs.max(1),
            TextComponent::text(&format!(
                "{}: {}s",
                tr(lang, "Completing in", "Selesai dalam"),
                secs
            ))
            .color_rgb(COLOR_DONE)
            .bold(true)
            .italic(false),
            vec![rgb_text(
                tr(
                    lang,
                    "Click Ready again or edit offers to stop.",
                    "Klik Siap lagi atau ubah tawaran untuk batal.",
                ),
                COLOR_CREAM,
            )],
        ),
        SessionPhase::Committing => (
            "lime_concrete",
            1u8,
            TextComponent::text(tr(lang, "Finalizing Trade...", "Menyelesaikan Trade..."))
                .color_rgb(COLOR_DONE)
                .bold(true)
                .italic(false),
            vec![],
        ),
    };
    ui_item(timer_key, timer_count, timer_title, timer_lore).await
}

pub async fn update_trade_timer(inv: &Inventory, lang: Lang, phase: SessionPhase) {
    let divider_key = match phase {
        SessionPhase::Countdown(_) => "yellow_stained_glass_pane",
        SessionPhase::Committing => "lime_stained_glass_pane",
        _ => "brown_stained_glass_pane",
    };
    let divider_pane = pane(divider_key, " ").await;
    for s in DIVIDER_SLOTS {
        inv.set_item(s, Some(divider_pane.clone().await)).await;
    }
    inv.set_item(SLOT_HEADER_TIMER, Some(build_timer_slot(lang, phase).await))
        .await;
}

pub async fn build_trade_slots(view: &TradeView<'_>) -> Vec<Option<ItemStack>> {
    let mut slots: Vec<Option<ItemStack>> = (0..GUI_SLOTS).map(|_| None).collect();

    let filler = pane("gray_stained_glass_pane", " ").await;
    for slot in &mut slots {
        *slot = Some(filler.clone().await);
    }

    let divider_key = match view.phase {
        SessionPhase::Countdown(_) => "yellow_stained_glass_pane",
        SessionPhase::Committing => "lime_stained_glass_pane",
        _ => "brown_stained_glass_pane",
    };
    let divider_pane = pane(divider_key, " ").await;
    for s in DIVIDER_SLOTS {
        slots[s as usize] = Some(divider_pane.clone().await);
    }

    let self_status_key = if view.self_ready {
        "lime_stained_glass_pane"
    } else {
        "gray_stained_glass_pane"
    };
    let self_status_pane = pane(self_status_key, " ").await;
    for s in SELF_STATUS_SLOTS {
        slots[s as usize] = Some(self_status_pane.clone().await);
    }

    let partner_status_key = if view.partner_ready {
        "lime_stained_glass_pane"
    } else {
        "gray_stained_glass_pane"
    };
    let partner_status_pane = pane(partner_status_key, " ").await;
    for s in PARTNER_STATUS_SLOTS {
        slots[s as usize] = Some(partner_status_pane.clone().await);
    }

    let self_count = view.self_previews.iter().filter(|p| p.is_some()).count();
    let partner_count = view.partner_previews.iter().filter(|p| p.is_some()).count();

    slots[SLOT_HEADER_SELF as usize] = Some(
        ui_item(
            "emerald",
            1,
            TextComponent::text(&format!("{} ({})", tr(view.lang, "Your Offer", "Tawaranmu"), view.self_name))
                .color_rgb(COLOR_ACCENT)
                .bold(true)
                .italic(false),
            vec![rgb_text(
                &format!(
                    "{}: {self_count}/16",
                    tr(view.lang, "Offered slots", "Slot ditawarkan"),
                ),
                COLOR_CREAM,
            )],
        )
        .await,
    );

    slots[SLOT_HEADER_PARTNER as usize] = Some(
        ui_item(
            "compass",
            1,
            TextComponent::text(&format!(
                "{} ({})",
                tr(view.lang, "Partner Offer", "Tawaran Partner"),
                view.partner_name
            ))
            .color_rgb(COLOR_CREAM)
            .bold(true)
            .italic(false),
            vec![rgb_text(
                &format!(
                    "{}: {partner_count}/16",
                    tr(view.lang, "Offered slots", "Slot ditawarkan"),
                ),
                COLOR_MUTED,
            )],
        )
        .await,
    );

    slots[SLOT_HEADER_TIMER as usize] = Some(build_timer_slot(view.lang, view.phase).await);

    // Leave empty offer slots blank and preserve slot positions.
    for (idx, &slot) in OWN_OFFER_SLOTS.iter().enumerate() {
        if let Some(Some(preview)) = view.self_previews.get(idx) {
            slots[slot as usize] = Some(preview.clone().await);
        } else {
            slots[slot as usize] = None;
        }
    }
    for (idx, &slot) in PARTNER_OFFER_SLOTS.iter().enumerate() {
        if let Some(Some(preview)) = view.partner_previews.get(idx) {
            slots[slot as usize] = Some(preview.clone().await);
        } else {
            slots[slot as usize] = None;
        }
    }

    let (ready_key, ready_title, ready_lore) = if view.self_ready {
        (
            "lime_dye",
            TextComponent::text(tr(view.lang, "Ready (Click to Unready)", "Siap (Klik untuk Batal)"))
                .color_rgb(COLOR_DONE)
                .bold(true)
                .italic(false),
            vec![rgb_text(
                tr(
                    view.lang,
                    "Waiting for trade confirmation.",
                    "Menunggu konfirmasi trade.",
                ),
                COLOR_CREAM,
            )],
        )
    } else {
        (
            "gray_dye",
            TextComponent::text(tr(view.lang, "Click to Ready", "Klik untuk Siap"))
                .color_rgb(COLOR_ACCENT)
                .bold(true)
                .italic(false),
            vec![rgb_text(
                tr(
                    view.lang,
                    "Verify the partner's items first.",
                    "Periksa item partner terlebih dahulu.",
                ),
                COLOR_MUTED,
            )],
        )
    };
    slots[SLOT_READY as usize] = Some(ui_item(ready_key, 1, ready_title, ready_lore).await);

    slots[SLOT_CLEAR as usize] = Some(
        ui_item(
            "grindstone",
            1,
            rgb_text(tr(view.lang, "Clear Your Offers", "Kosongkan Tawaranmu"), COLOR_CREAM),
            vec![rgb_text(
                tr(
                    view.lang,
                    "Resets both Ready states.",
                    "Mereset status Siap kedua pemain.",
                ),
                COLOR_MUTED,
            )],
        )
        .await,
    );

    slots[SLOT_HELP as usize] = Some(
        ui_item(
            "book",
            1,
            rgb_text(tr(view.lang, "How to Trade", "Cara Trade"), COLOR_ACCENT),
            vec![
                rgb_text(
                    tr(
                        view.lang,
                        "Click items in your inventory below to offer.",
                        "Klik item di inventory bawah untuk menawarkan.",
                    ),
                    COLOR_CREAM,
                ),
                rgb_text(
                    tr(
                        view.lang,
                        "Click an offered item on the left to remove it.",
                        "Klik item di sisi kiri untuk menarik kembali.",
                    ),
                    COLOR_CREAM,
                ),
                rgb_text(
                    tr(
                        view.lang,
                        "Items stay locked in your inventory until commit.",
                        "Item tetap aman di inventory sampai selesai.",
                    ),
                    COLOR_MUTED,
                ),
            ],
        )
        .await,
    );

    slots[SLOT_CANCEL as usize] = Some(
        ui_item(
            "oak_door",
            1,
            TextComponent::text(tr(view.lang, "Cancel Trade", "Batalkan Trade"))
                .color_rgb(COLOR_WARN)
                .bold(true)
                .italic(false),
            vec![rgb_text(
                tr(
                    view.lang,
                    "Closes the window without moving any items.",
                    "Menutup menu tanpa memindahkan item.",
                ),
                COLOR_MUTED,
            )],
        )
        .await,
    );

    let partner_ready_item = if view.partner_ready {
        ui_item(
            "lime_concrete",
            1,
            TextComponent::text(&format!(
                "{}: {}",
                view.partner_name,
                tr(view.lang, "READY", "SIAP")
            ))
            .color_rgb(COLOR_DONE)
            .bold(true)
            .italic(false),
            vec![],
        )
        .await
    } else {
        ui_item(
            "gray_dye",
            1,
            rgb_text(
                &format!(
                    "{}: {}",
                    view.partner_name,
                    tr(view.lang, "Not ready", "Belum siap")
                ),
                COLOR_MUTED,
            ),
            vec![],
        )
        .await
    };
    slots[SLOT_PARTNER_READY as usize] = Some(partner_ready_item);

    slots
}

pub async fn create_trade_gui(view: &TradeView<'_>) -> (Gui, Inventory) {
    // Fixed title lets updates replace slots in place without sending OpenScreen.
    let title = TextComponent::text("NXTrade")
        .color_rgb(TITLE_CHARCOAL)
        .bold(true);

    let gui = Gui::new(Screen::Generic9x6, title);
    gui.set_allow_grab_items(false).await;
    gui.set_allow_put_items(false).await;

    let inv = gui.get_inventory().await;
    let slots = build_trade_slots(view).await;
    inv.set_all_items(slots).await;
    (gui, inv)
}
