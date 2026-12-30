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

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use mod_api::*;

use progress::QuestProgress;
use quest_def::ObjType;

pub(crate) const SCREEN_ID: &str = "questcore";

static PROGRESS_KEY: OnceLock<AttachmentKey<QuestProgress>> = OnceLock::new();
pub(crate) static SET_HUD_SHOWN: OnceLock<SettingKey> = OnceLock::new();
pub(crate) static SET_HUD_COLLAPSED: OnceLock<SettingKey> = OnceLock::new();
pub(crate) static SET_BIG_TEXT: OnceLock<SettingKey> = OnceLock::new();
pub(crate) static SET_SCROLL_SENSITIVITY: OnceLock<SettingKey> = OnceLock::new();

pub(crate) fn setting_bool(cell: &OnceLock<SettingKey>, host: &dyn Host, default: bool) -> bool {
    cell.get()
        .and_then(|k| host.setting_bool(*k).ok())
        .unwrap_or(default)
}

// 客户端命令队列：所有交互产生的服务端指令统一在 client_tick_pre(&mut dyn ClientHost) 发送
static PENDING_CMDS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static CLOSE_REQUESTED: AtomicBool = AtomicBool::new(false);
pub(crate) static CLIENT_TICK: AtomicU32 = AtomicU32::new(0);

// 客户端只读进度缓存（服务端附件同步副本）。打开屏幕时 local_player 仍在，只有真正退出世界才清空。
static CLIENT_PROGRESS: Mutex<Option<QuestProgress>> = Mutex::new(None);
static CLIENT_GREETED: AtomicBool = AtomicBool::new(false);
static MOD_KEY_MAPPING: Mutex<Option<ModKeyMappingRef>> = Mutex::new(None);

pub(crate) fn request_close() {
    CLOSE_REQUESTED.store(true, Ordering::Relaxed);
}

pub(crate) fn queue_cmd(cmd: impl Into<String>) {
    if let Ok(mut q) = PENDING_CMDS.lock() {
        if q.len() < 32 {
            q.push_back(cmd.into());
        }
    }
}

pub(crate) fn setting_f64(cell: &OnceLock<SettingKey>, host: &dyn Host, default: f64) -> f64 {
    cell.get()
        .and_then(|k| host.setting_f64(*k).ok())
        .unwrap_or(default)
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
    let batch: Vec<String> = PENDING_CMDS
        .lock()
        .ok()
        .map(|mut q| {
            let n = q.len().min(4);
            q.drain(..n).collect()
        })
        .unwrap_or_default();
    if !batch.is_empty() && host.local_player().is_some() {
        for cmd in batch {
            let _ = host.send_chat(&cmd);
        }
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

/// 解析并缓存 K 键映射句柄（只在注册表就绪后成功一次；句柄会跟聊天/界面变化保持不变）。
pub(crate) fn resolve_key_mapping_once(host: &dyn ClientHost) {
    if let Ok(mut g) = MOD_KEY_MAPPING.lock() {
        if g.is_none() {
            if let Ok(m) = host.mod_key_mapping("questcore", "open_book") {
                *g = Some(m);
            }
        }
    }
}

/// 游戏内且无任何界面（`playing`）时，消费一次 K 键点击 -> 打开任务书。
/// 打开界面时 `consume_click` 的点击计数被游戏丢弃（不加入），故只在无屏时生效；
/// 任务屏内关闭改由 `screen_key_pressed_pre` 处理 K。
pub(crate) fn poll_mod_key_open_book(host: &mut dyn ClientHost) {
    if !host.playing() {
        return;
    }
    if host.mod_screen().is_some() {
        return;
    }
    let mut m_ref: Option<ModKeyMappingRef> = None;
    if let Ok(g) = MOD_KEY_MAPPING.lock() {
        m_ref = g.clone();
    }
    let Some(m) = m_ref else {
        resolve_key_mapping_once(host);
        return;
    };
    match m.consume_click(host) {
        Ok(true) => open_quest_screen(host),
        Ok(false) => {}
        Err(_) => {
            // 句柄失效（客户端或注册表替换）：重新解析一次
            if let Ok(mut g) = MOD_KEY_MAPPING.lock() {
                *g = None;
            }
        }
    }
}

pub(crate) fn open_quest_screen(host: &mut dyn ClientHost) {
    if host.local_player().is_none() {
        return;
    }
    if host.mod_screen() != Some(SCREEN_ID) {
        ui::clear_transient_on_open(setting_bool(&SET_BIG_TEXT, host, false));
        let _ = host.mod_screen_open(SCREEN_ID);
    }
}

struct QuestBookPart;

#[mod_api::sunrise_part]
impl ItemPart for QuestBookPart {
    fn use_item(&self, host: HostSide<'_>, _event: &mut UseItemEvent<'_>) -> Option<InteractionResult> {
        if let HostSide::Client(chost) = host {
            if chost.mod_screen() != Some(SCREEN_ID) {
                open_quest_screen(chost);
                return Some(InteractionResult::Success);
            }
        }
        None
    }
}


fn walk_text(t: &Text, out: &mut String) {
    match &t.content {
        mod_api::text::TextContent::Literal(s) => out.push_str(s),
        mod_api::text::TextContent::Translatable { fallback, .. } => {
            if let Some(fb) = fallback {
                out.push_str(fb);
            }
        }
        _ => {}
    }
    for child in &t.children {
        walk_text(child, out);
    }
}

fn plain_text(t: &Text) -> String {
    let mut out = String::new();
    walk_text(t, &mut out);
    out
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
            log::info!(target: "questcore", "catalog loaded: {} groups, {} chapters, {} quests", cat.groups.len(), cat.chapters.len(), cat.quests.len());
        } else {
            log::warn!(target: "questcore", "catalog loaded with {} issue(s): {} quests kept, {} chapters, {} groups", cat.errors.len(), cat.quests.len(), cat.chapters.len(), cat.groups.len());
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
        match r.register_setting(SettingSpec::toggle(
            "hud_collapsed",
            "questcore.setting.hud_collapsed",
            false,
        )) {
            Ok(k) => { let _ = SET_HUD_COLLAPSED.set(k); }
            Err(e) => log::error!(target: "questcore", "register setting hud_collapsed failed: {:?}", e),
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

        r.register_key_mapping(
            KeyRegistration::new("open_book", "key.keyboard.k")
                .label("questcore.key.open_book")
                .category("questcore.keys")
                .context(KeyConflictContext::InGame),
        );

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

    fn player_respawned(&self, host: &mut dyn ServerHost, event: &mut PlayerRespawnedEvent<'_>) {
        server::on_player_respawned(host, event.player);
    }

    fn item_crafted(&self, host: &mut dyn ServerHost, event: &mut ItemCraftedEvent<'_>) {
        let count = event.stack.count().max(1);
        server::on_item_event(host, event.player, ObjType::Craft, event.stack.item(), count);
    }

    /// 熔炼：只在服务端侧计数（客户端预测会重复触发）。
    fn item_smelted(&self, host: HostSide<'_>, event: &mut ItemSmeltedEvent<'_>) {
        let HostSide::Server(h) = host else { return };
        let count = event.amount_removed.max(1);
        let uuid = event.player.uuid();
        server::on_item_event(h, uuid, ObjType::Smelt, event.stack.item(), count);
    }

    /// 钓鱼：`drops` 是本次收竿得到的物品列表（可能为空），逐个累加。
    fn item_fished(&self, host: &mut dyn ServerHost, event: &mut ItemFishedEvent<'_, '_>) -> Flow {
        let uuid = event.player;
        let mut counts: Vec<(ItemKey, u32)> = Vec::new();
        for stack in event.drops.iter() {
            let item = stack.item();
            let n = stack.count().max(1);
            if let Some(slot) = counts.iter_mut().find(|(k, _)| *k == item) {
                slot.1 = slot.1.saturating_add(n);
            } else {
                counts.push((item, n));
            }
        }
        for (item, n) in counts {
            server::on_item_event(host, uuid, ObjType::Fish, item, n);
        }
        Flow::Continue
    }

    /// 放置方块：只认 placer 是玩家（用 `entity_uuid` 判定，实体/末影人/雪傀儡不计）。
    fn entity_place(&self, host: &mut dyn ServerHost, event: &mut EntityPlaceEvent) -> Flow {
        let Some(placer) = event.placer else { return Flow::Continue };
        let Some(uuid) = placer.uuid(host) else { return Flow::Continue };
        if host.player(uuid).is_none() {
            return Flow::Continue;
        }
        let block = event.state.block();
        // 一次放置事件计 1（床/门等 Multi 放置仍只算一次，避免「放 2 张床」被一次完成）
        server::on_block_placed(host, uuid, block, 1);
        Flow::Continue
    }

    /// 入睡：必须排除 `wake_immediately`（死亡/床丢失/模组强制唤醒），
    /// 且用世界天数防同一天重复计数。
    fn player_bed_leave(&self, host: &mut dyn ServerHost, event: &mut PlayerBedLeaveEvent<'_>) {
        if event.wake_immediately {
            return;
        }
        let uuid = event.player;
        let Some(player) = host.player(uuid) else { return };
        let Some(level) = player.level(host) else { return };
        let Some(day_time) = level.day_time(host) else { return };
        let day = day_time.div_euclid(24_000);
        server::on_slept(host, uuid, day);
    }

    /// 抵达维度：跨维度传送落地时触发一次。
    fn player_changed_dimension(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerChangedDimensionEvent<'_>,
    ) {
        server::on_dimension_changed(host, event.player, event.to);
    }

    /// 驯服动物：`tamer` 是玩家 uuid。
    fn animal_tame(&self, host: &mut dyn ServerHost, event: &mut AnimalTameEvent<'_>) -> Flow {
        server::on_animal_tamed(host, event.tamer, event.kind);
        Flow::Continue
    }

    /// 附魔：`item` 是附魔后的成品，按物品 id 计一次。
    fn enchant_item(&self, host: &mut dyn ServerHost, event: &mut EnchantItemEvent<'_>) {
        let item = event.item.item();
        server::on_item_event(host, event.player, ObjType::Enchant, item, 1);
    }

    /// 村民 / 流浪商人交易：玩家从 `acting_player()` 取得。
    fn trade_with_villager(
        &self,
        host: &mut dyn ServerHost,
        event: &mut TradeWithVillagerEvent<'_>,
    ) {
        let Some(player) = host.players().acting_player() else { return };
        let item = event.offer.result.item();
        let kind = event.kind;
        server::on_villager_trade(host, player.uuid(), item, kind);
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

        if host.local_player().is_some() {
            // 进世界后只保留服务端那一条 [QuestCore] 提示；此处不再重复聊天提示。
            let _ = CLIENT_GREETED.swap(true, Ordering::Relaxed);
            // 解析并缓存 K 键映射句柄（client 注册表就绪后成功）
            resolve_key_mapping_once(host);
            // 游戏内无屏幕时轮询 K 键点击 -> 开任务书
            poll_mod_key_open_book(host);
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
        if event.key == "key.keyboard.escape" || event.key == "key.keyboard.k" {
            request_close();
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN_ID) && event.screen.mod_screen != Some(SCREEN_ID) {
            return Flow::Continue;
        }
        if event.button != 0 {
            return Flow::Continue;
        }
        let big = setting_bool(&SET_BIG_TEXT, host, false);
        if let Ok(mut st) = ui::ui_state().lock() {
            st.on_press(quest_def::catalog(), big, event.screen.mouse);
        }
        Flow::Cancel
    }

    fn screen_mouse_dragged_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseDraggedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN_ID) && event.screen.mod_screen != Some(SCREEN_ID) {
            return Flow::Continue;
        }
        if event.button != 0 {
            return Flow::Continue;
        }
        let big = setting_bool(&SET_BIG_TEXT, host, false);
        let sens = setting_f64(&SET_SCROLL_SENSITIVITY, host, 1.0).clamp(0.1, 8.0) as f32;
        if let Ok(mut st) = ui::ui_state().lock() {
            st.on_drag(quest_def::catalog(), big, event.screen.mouse, event.delta, sens);
        }
        Flow::Cancel
    }

    fn screen_mouse_scrolled_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseScrolledPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN_ID) && event.screen.mod_screen != Some(SCREEN_ID) {
            return Flow::Continue;
        }
        let big = setting_bool(&SET_BIG_TEXT, host, false);
        let sens = setting_f64(&SET_SCROLL_SENSITIVITY, host, 1.0).clamp(0.1, 8.0) as f32;
        if let Ok(mut st) = ui::ui_state().lock() {
            st.on_scroll(quest_def::catalog(), big, event.screen.mouse, event.scroll, sens);
        }
        Flow::Cancel
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN_ID) && event.screen.mod_screen != Some(SCREEN_ID) {
            return Flow::Continue;
        }
        if event.button != 0 {
            return Flow::Continue;
        }
        let big = setting_bool(&SET_BIG_TEXT, host, false);
        let now = CLIENT_TICK.load(Ordering::Relaxed);
        let eff = if let Ok(mut st) = ui::ui_state().lock() {
            st.on_release(quest_def::catalog(), big, event.screen.mouse, now).1
        } else {
            None
        };
        match eff {
            Some(ui::UiEffect::RawCommand(cmd)) => queue_cmd(cmd),
            Some(ui::UiEffect::ToggleHudCollapsed) => {
                if let Some(k) = SET_HUD_COLLAPSED.get() {
                    let cur = setting_bool(&SET_HUD_COLLAPSED, host, false);
                    let _ = host.set_setting(*k, SettingValue::Toggle(!cur));
                }
            }
            None => {}
        }
        Flow::Cancel
    }

    fn client_chat_received(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut ClientChatReceivedEvent<'_>,
    ) -> Flow {
        let plain = plain_text(event.message);
        if plain.contains("[任务]") {
            ui::show_server_banner(&plain, CLIENT_TICK.load(Ordering::Relaxed));
        }
        Flow::Continue
    }

}
