//! QuestCore —— 纯 `mod_api` 通用数据驱动任务书模组（Starling 0.9.3 / Sunrise 26.3）。
//!
//! Phase 1：任务模型与 JSON 解析、附件持久化/同步/死亡保留、服务端目标判定与手动领奖、
//! `/quest` 系列命令、任务手册物品与本地开屏命令、右上角 HUD。

#![deny(unsafe_code)]

mod commands;
mod hud;
mod progress;
mod quest_def;
mod quests_gen;
mod server;
mod ui;

#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use mod_api::*;

use progress::QuestProgress;
use quest_def::ObjType;

pub(crate) const SCREEN_ID: &str = "questcore";

static PROGRESS_KEY: OnceLock<AttachmentKey<QuestProgress>> = OnceLock::new();
pub(crate) static SET_HUD_SHOWN: OnceLock<SettingKey> = OnceLock::new();
pub(crate) static SET_BIG_TEXT: OnceLock<SettingKey> = OnceLock::new();
pub(crate) static SET_SCROLL_SENSITIVITY: OnceLock<SettingKey> = OnceLock::new();

pub(crate) fn setting_bool(cell: &OnceLock<SettingKey>, host: &dyn Host, default: bool) -> bool {
    cell.get()
        .and_then(|k| host.setting_bool(*k).ok())
        .unwrap_or(default)
}

// 客户端命令队列：所有交互产生的服务端指令统一在 client_tick_pre(&mut dyn ClientHost) 发送
static CLOSE_REQUESTED: AtomicBool = AtomicBool::new(false);
pub(crate) static CLIENT_TICK: AtomicU32 = AtomicU32::new(0);

// 客户端只读进度缓存（服务端附件同步副本）。打开屏幕时 local_player 仍在，只有真正退出世界才清空。
static CLIENT_PROGRESS: Mutex<Option<QuestProgress>> = Mutex::new(None);
static CLIENT_GREETED: AtomicBool = AtomicBool::new(false);

pub(crate) fn request_close() {
    CLOSE_REQUESTED.store(true, Ordering::Relaxed);
}

pub(crate) fn ui_state_snapshot() -> Option<QuestProgress> {
    CLIENT_PROGRESS.lock().ok().and_then(|g| g.clone())
}

fn read_synced_progress(host: &mut dyn ClientHost) -> Option<QuestProgress> {
    let lp = host.local_player()?;
    PROGRESS_KEY.get()?.get(host, Holder::Player(lp.uuid()), |v| v.clone()).ok()
}

fn drain_client_queues(host: &mut dyn ClientHost) {
    if CLOSE_REQUESTED.swap(false, Ordering::Relaxed) {
        host.mod_screen_close(SCREEN_ID);
    }
    if host.local_player().is_none() {
        if let Ok(mut g) = CLIENT_PROGRESS.lock() {
            *g = None;
        }
        CLIENT_GREETED.store(false, Ordering::Relaxed);
        return;
    }
    if let Some(st) = read_synced_progress(host) {
        if let Ok(mut g) = CLIENT_PROGRESS.lock() {
            *g = Some(st);
        }
    }
}

fn open_or_close_book(host: &mut dyn ClientHost) {
    if host.local_player().is_none() {
        return;
    }
    if host.mod_screen() == Some(SCREEN_ID) {
        host.mod_screen_close(SCREEN_ID);
    } else {
        let _ = host.mod_screen_open(SCREEN_ID);
    }
}

struct QuestBookPart;

#[mod_api::sunrise_part]
impl ItemPart for QuestBookPart {
    fn use_item(&self, host: HostSide<'_>, _event: &mut UseItemEvent<'_>) -> Option<InteractionResult> {
        if let HostSide::Client(chost) = host {
            if chost.mod_screen() != Some(SCREEN_ID) {
                chost.mod_screen_open(SCREEN_ID);
                return Some(InteractionResult::Success);
            }
        }
        None
    }
}

#[derive(Default)]
pub struct QuestCoreMod;

#[mod_api::sunrise_mod]
impl Hooks for QuestCoreMod {
    fn items(&self, _cx: &RegistrationContext, event: &mut ItemsEvent<'_>) {
        let mut book = Item::new("questcore:quest_book", "minecraft:book");
        book.max_stack_size = Some(1);
        book.rarity = Some(Rarity::Uncommon);
        let _ = event.register(book);
    }

    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        // 首次解析内置任务目录并一次性写入日志（错误只记日志与跳过，绝不 panic）
        let cat = quest_def::catalog();
        if cat.errors.is_empty() {
            log::info!(target: "questcore", "catalog loaded: {} quests, {} chapters", cat.quests.len(), cat.chapters.len());
        } else {
            log::warn!(target: "questcore", "catalog loaded with {} issue(s): {} quests kept, {} chapters", cat.errors.len(), cat.quests.len(), cat.chapters.len());
            for err in &cat.errors {
                log::error!(target: "questcore", "quest skipped: {}", err);
            }
        }

        match r.register_setting(SettingSpec::toggle(
            "hud_shown",
            "questcore.setting.hud_shown",
            true,
        )) {
            Ok(k) => { let _ = SET_HUD_SHOWN.set(k); }
            Err(e) => log::error!(target: "questcore", "register setting hud_shown failed: {:?}", e),
        }
        match r.register_setting(SettingSpec::toggle(
            "big_text",
            "questcore.setting.big_text",
            false,
        )) {
            Ok(k) => { let _ = SET_BIG_TEXT.set(k); }
            Err(e) => log::error!(target: "questcore", "register setting big_text failed: {:?}", e),
        }
        match r.register_setting(SettingSpec::range(
            "scroll_sensitivity",
            "questcore.setting.scroll_sensitivity",
            0.5,
            3.0,
            0.1,
            1.0,
        )) {
            Ok(k) => { let _ = SET_SCROLL_SENSITIVITY.set(k); }
            Err(e) => log::error!(target: "questcore", "register setting scroll_sensitivity failed: {:?}", e),
        }

        // 顺序要求：serialize -> sync -> copy_on_death（copy_on_death 必须在 serialize 之后）
        match r.register_attachment_type(
            AttachmentDescriptor::new("questcore:progress", QuestProgress::default)
                .serialize(AttachmentCodec { encode: progress::encode_disk, decode: progress::decode_disk })
                .sync(AttachmentSyncCodec { encode: progress::encode_sync, decode: progress::decode_disk })
                .copy_on_death(),
        ) {
            Ok(k) => { let _ = PROGRESS_KEY.set(k); }
            Err(e) => log::error!(target: "questcore", "register attachment questcore:progress failed: {:?}", e),
        }

        let book_key = r.item_key("questcore:quest_book");
        r.item_part(book_key, QuestBookPart);
    }

    fn register_commands(&self, _host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        commands::register_server(event);
    }

    fn register_client_commands(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut RegisterClientCommandsEvent<'_>,
    ) {
        commands::register_client(event);
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        if let Some(p) = host.player(event.player) {
            server::on_player_login(host, p);
        }
    }

    fn item_crafted(&self, host: &mut dyn ServerHost, event: &mut ItemCraftedEvent<'_>) {
        let count = event.stack.count().max(1);
        server::on_item_event(host, event.player, ObjType::Craft, event.stack.item(), count);
    }

    fn player_destroyed_block(&self, host: HostSide<'_>, event: &mut PlayerDestroyedBlockEvent) {
        let HostSide::Server(h) = host else { return };
        let Some(p) = h.players().acting_player() else { return };
        server::on_block_broken(h, p, event.state.block());
    }

    fn living_death_post(&self, host: &mut dyn ServerHost, event: &mut LivingDeathPostEvent<'_>) {
        if event.player.is_some() || event.kind == "minecraft:player" {
            return;
        }
        if let Some(killer) = event.credited_player {
            let candidates = server::entity_candidates(host, event.kind);
            server::on_progress_event(host, killer, ObjType::Kill, candidates, 1);
        }
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPreEvent) {
        CLIENT_TICK.fetch_add(1, Ordering::Relaxed);
        drain_client_queues(host);

        if host.local_player().is_some() && !CLIENT_GREETED.swap(true, Ordering::Relaxed) {
            let _ = host.chat_line(Text::literal("§b[QuestCore] 输入 /quest 或按 K 打开任务书，右上角显示追踪进度。"));
        }
    }

    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        if event.action == KeyAction::Press && event.key == "key.keyboard.k" {
            open_or_close_book(host);
        }
    }

    fn render_gui_post(&self, host: &dyn ClientHost, event: &mut RenderGuiPostEvent<'_>) {
        if host.local_player().is_none() || host.mod_screen().is_some() {
            return;
        }
        if let Some(st) = ui_state_snapshot() {
            hud::draw_hud(host, &mut *event.draw, &st);
        }
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(SCREEN_ID) && event.screen.mod_screen != Some(SCREEN_ID) {
            return;
        }
        let st = ui_state_snapshot();
        ui::draw_screen(host, &mut *event.draw, event.screen.mouse, st.as_ref());
    }

    fn screen_key_pressed_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN_ID) && event.screen.mod_screen != Some(SCREEN_ID) {
            return Flow::Continue;
        }
        if event.key == "key.keyboard.escape" || (event.key == "key.keyboard.k" && !event.repeat) {
            request_close();
            return Flow::Cancel;
        }
        Flow::Continue
    }
}
