//! QuestCore —— 纯 `mod_api` 通用任务核心模组（Starling 0.9.3 / Sunrise 26.3）。
//!
//! 数据与引擎分离：任务内容定义在 `data/questcore/quests/*.json`，由 `tools/gen_quests_rs.py`
//! 生成 `src/quests_gen.rs` 静态表（遵守官方预编译禁用 `include!` 的红线）。
//! 模块分工：
//! - `quest` / `quests_gen`：静态定义与规范化 id（`canon_id`）
//! - `state` / `persist`：进度状态、v2 显式 NBT 字段编解码（持久化与同步共用）及 v1 自动迁移
//! - `engine` / `tree`：前置解锁、状态分类、自动追踪、节点树布局（纯逻辑，可单测）
//! - `screen`：右上角 HUD（含折叠）与触屏优先任务书界面（列表/分类/节点树）

#![deny(unsafe_code)]

mod engine;
mod persist;
mod quest;
mod quests_gen;
mod screen;
mod state;
mod tree;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use mod_api::*;

use state::PlayerQuestState;

pub const ID: &str = "questcore";
pub const SCREEN: &str = "questcore";

// ============================================================================
// 附件：进度持久化 + 同步 + copy_on_death（持久化与同步编解码完全同一实现）
// ============================================================================

static PROGRESS_KEY: OnceLock<AttachmentKey<PlayerQuestState>> = OnceLock::new();

fn encode_state(st: &PlayerQuestState, cx: &CodecContext) -> Result<Option<Compound>, AttachmentError> {
    persist::encode_for_codec(st, cx)
}

fn decode_state(c: &Compound, cx: &CodecContext) -> Result<PlayerQuestState, AttachmentError> {
    persist::decode_for_codec(c, cx)
}

fn sync_encode(
    st: &PlayerQuestState,
    cx: &CodecContext,
    initial: bool,
) -> Result<Option<Compound>, AttachmentError> {
    persist::sync_encode_for_codec(st, cx, initial)
}

fn holder_of(p: PlayerRef) -> Holder {
    Holder::Player(p.uuid())
}

fn state_get(host: &mut dyn Host, p: PlayerRef) -> Option<PlayerQuestState> {
    PROGRESS_KEY
        .get()?
        .get(host, holder_of(p), |v| v.clone())
        .ok()
        .map(|mut st| {
            st.trim_to(quests_gen::QUESTS.len());
            st
        })
}

fn state_set(host: &mut dyn ServerHost, p: PlayerRef, st: PlayerQuestState) {
    if let Some(k) = PROGRESS_KEY.get() {
        if k.set(host, holder_of(p), st).is_ok() {
            // set 已在 tick 末自动排队同步，再显式 sync_data 确保立即入队一次。
            let _ = k.sync_data(host, holder_of(p));
        }
    }
}

fn client_state(host: &mut dyn ClientHost) -> Option<PlayerQuestState> {
    let p = host.local_player()?;
    let mut st = PROGRESS_KEY
        .get()?
        .get(host, holder_of(p), |v| v.clone())
        .ok()?;
    st.trim_to(quests_gen::QUESTS.len());
    Some(st)
}

// ============================================================================
// 设置项
// ============================================================================

static SET_HUD_SHOWN: OnceLock<SettingKey> = OnceLock::new();
static SET_HUD_DESC: OnceLock<SettingKey> = OnceLock::new();
static SET_BIG_TEXT: OnceLock<SettingKey> = OnceLock::new();
static SET_HUD_SCALE: OnceLock<SettingKey> = OnceLock::new();
static SET_HUD_COLLAPSED: OnceLock<SettingKey> = OnceLock::new();
static SET_HUD_Y_OFFSET: OnceLock<SettingKey> = OnceLock::new();

fn setting_bool(cell: &OnceLock<SettingKey>, host: &dyn Host, default: bool) -> bool {
    cell.get()
        .and_then(|k| host.setting_bool(*k).ok())
        .unwrap_or(default)
}

fn setting_f64(cell: &OnceLock<SettingKey>, host: &dyn Host, default: f64) -> f64 {
    cell.get()
        .and_then(|k| host.setting_f64(*k).ok())
        .unwrap_or(default)
}

pub(crate) fn big_text_enabled(host: &dyn Host) -> bool {
    setting_bool(&SET_BIG_TEXT, host, false)
}

pub(crate) fn hud_collapsed_setting(host: &dyn Host) -> bool {
    // 若 `set_setting` 在渲染只读 Host 上读到旧值，以客户端每 tick 缓存为准
    let from_setting = setting_bool(&SET_HUD_COLLAPSED, host, false);
    let cached = HUD_COLLAPSED_CACHE.load(Ordering::Relaxed);
    if from_setting != cached {
        // 设置读取成功即采用设置值（set_setting 已同步持久化并更新 Options）
        return from_setting;
    }
    cached
}

fn set_hud_collapsed_client(host: &mut dyn ClientHost, want: bool) {
    if let Some(k) = SET_HUD_COLLAPSED.get() {
        let _ = host.set_setting(*k, SettingValue::Toggle(want));
    }
    HUD_COLLAPSED_CACHE.store(want, Ordering::Relaxed);
}

fn toggle_hud_collapsed_client(host: &mut dyn ClientHost) -> bool {
    let cur = hud_collapsed_setting(host);
    let next = !cur;
    set_hud_collapsed_client(host, next);
    next
}

fn tick_recently(prev: u32, now: u32) -> bool {
    now.wrapping_sub(prev) <= 3
}

/// 打开/关闭任务书（带 tick 去重：`mod_key_mapping_consume_click` 与 `input_key` 对同一次按键都会触发）。
fn trigger_book_toggle(host: &mut dyn ClientHost) {
    let now = CLIENT_TICK.load(Ordering::Relaxed);
    let last = LAST_BOOK_TRIGGER_TICK.load(Ordering::Relaxed);
    if now != u32::MAX - 100 && tick_recently(last, now) {
        return;
    }
    LAST_BOOK_TRIGGER_TICK.store(now, Ordering::Relaxed);
    if host.mod_screen() == Some(SCREEN) {
        host.mod_screen_close(SCREEN);
    } else if host.local_player().is_some() && (host.mod_screen().is_none() || host.playing()) {
        host.mod_screen_open(SCREEN);
    }
}

fn trigger_hud_toggle(host: &mut dyn ClientHost, announce: bool) {
    let now = CLIENT_TICK.load(Ordering::Relaxed);
    let last = LAST_HUD_TRIGGER_TICK.load(Ordering::Relaxed);
    if now != u32::MAX - 100 && tick_recently(last, now) {
        return;
    }
    LAST_HUD_TRIGGER_TICK.store(now, Ordering::Relaxed);
    let next = toggle_hud_collapsed_client(host);
    if announce {
        let msg = if next { "任务 HUD 已折叠（按 H 或输入 /qc hud 展开）" } else { "任务 HUD 已展开" };
        let _ = host.chat_line(Text::literal(format!("§b[QuestCore] {msg}")));
    }
}

// ============================================================================
// 客户端共享缓存与异步队列
// ============================================================================

static CLIENT_STATE: Mutex<Option<PlayerQuestState>> = Mutex::new(None);
static CLIENT_BANNER: Mutex<Option<(String, u32)>> = Mutex::new(None);
static PENDING_CMDS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static CLOSE_SCREEN: AtomicBool = AtomicBool::new(false);
static CLIENT_TICK: AtomicU32 = AtomicU32::new(0);
static HUD_COLLAPSED_CACHE: AtomicBool = AtomicBool::new(false);
static LAST_MOUSE_HUD_TOGGLE: AtomicU32 = AtomicU32::new(0);
static LAST_BOOK_TRIGGER_TICK: AtomicU32 = AtomicU32::new(u32::MAX - 100);
static LAST_HUD_TRIGGER_TICK: AtomicU32 = AtomicU32::new(u32::MAX - 100);
static KEY_OPEN_CACHE: Mutex<Option<ModKeyMappingRef>> = Mutex::new(None);
static KEY_HUD_CACHE: Mutex<Option<ModKeyMappingRef>> = Mutex::new(None);

/// 解析并消费模组键位映射点击。返回 (映射可用, 是否有点击)。
/// 句柄跨 tick 缓存；若客户端/roster 重建返回 `Stale` 则清缓存下次重解析。
fn drain_mapping_clicks(
    host: &mut dyn ClientHost,
    id: &str,
    cache: &Mutex<Option<ModKeyMappingRef>>,
) -> (bool, bool) {
    let mut mapping = cache.lock().ok().and_then(|g| *g);
    if mapping.is_none() {
        match host.mod_key_mapping(ID, id) {
            Ok(m) => {
                mapping = Some(m);
                if let Ok(mut g) = cache.lock() {
                    *g = Some(m);
                }
            }
            Err(_) => return (false, false),
        }
    }
    let Some(m) = mapping else { return (false, false) };
    let mut clicked = false;
    for _ in 0..16 {
        match m.consume_click(host) {
            Ok(true) => clicked = true,
            Ok(false) => return (true, clicked),
            Err(ModKeyRefusal::Stale) => {
                if let Ok(mut g) = cache.lock() {
                    *g = None;
                }
                return (true, clicked);
            }
            Err(_) => return (false, clicked),
        }
    }
    (true, clicked)
}

pub(crate) fn queue_cmd(cmd: impl Into<String>) {
    if let Ok(mut q) = PENDING_CMDS.lock() {
        if q.len() < 16 {
            q.push_back(cmd.into());
        }
    }
}

pub(crate) fn request_close() {
    CLOSE_SCREEN.store(true, Ordering::Relaxed);
}

pub(crate) fn show_banner(text: impl Into<String>) {
    let tick = CLIENT_TICK.load(Ordering::Relaxed);
    if let Ok(mut b) = CLIENT_BANNER.lock() {
        *b = Some((text.into(), tick));
    }
}

pub(crate) fn banner_now() -> Option<String> {
    let tick = CLIENT_TICK.load(Ordering::Relaxed);
    CLIENT_BANNER.lock().ok().and_then(|b| {
        b.as_ref().and_then(|(s, born)| {
            if tick.wrapping_sub(*born) < 60 {
                Some(s.clone())
            } else {
                None
            }
        })
    })
}

/// 客户端缓存刷新决策（纯函数，供 `refresh_client_cache` 与回归单测共用）。
///
/// 关键不变量：**只要本地玩家存在（在世界里），哪怕打开了任务屏 / 暂停菜单 / 聊天框导致 `playing()==false`，
/// 也绝不能清空已同步的进度缓存。** 只有真正离开世界（`local_player` 为 None）才清空。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CacheAction {
    Clear,
    Replace,
    KeepLastKnown,
}

pub(crate) fn cache_action_for_tick(local_player_present: bool, attachment_read_ok: bool) -> CacheAction {
    if !local_player_present {
        CacheAction::Clear
    } else if attachment_read_ok {
        CacheAction::Replace
    } else {
        CacheAction::KeepLastKnown
    }
}

/// HUD 与任务屏共用的唯一状态归一化入口（纯函数）。
/// 输入来自同一个 `CLIENT_STATE`（服务端附件同步副本）；对无效 `tracked` 统一回落自动追踪。
pub(crate) fn normalize_ui_state(cached: Option<PlayerQuestState>) -> Option<PlayerQuestState> {
    let mut st = cached?;
    st.trim_to(quests_gen::QUESTS.len());
    engine::ensure_valid_tracking(&mut st);
    Some(st)
}

pub(crate) fn ui_state_snapshot() -> Option<PlayerQuestState> {
    let cached = CLIENT_STATE.lock().ok().and_then(|g| g.clone());
    normalize_ui_state(cached)
}

fn refresh_client_cache(host: &mut dyn ClientHost) {
    let local_present = host.local_player().is_some();
    let fetched = if local_present { client_state(host) } else { None };
    match cache_action_for_tick(local_present, fetched.is_some()) {
        CacheAction::Clear => {
            if let Ok(mut g) = CLIENT_STATE.lock() {
                *g = None;
            }
        }
        CacheAction::Replace => {
            if let Some(st) = fetched {
                let collapsed = setting_bool(&SET_HUD_COLLAPSED, host, false);
                HUD_COLLAPSED_CACHE.store(collapsed, Ordering::Relaxed);
                if let Ok(mut g) = CLIENT_STATE.lock() {
                    *g = Some(st);
                }
            }
        }
        CacheAction::KeepLastKnown => {}
    }
}

// ============================================================================
// 服务端目标匹配与推进
// ============================================================================

fn item_id_of(host: &dyn Host, item: ItemKey) -> String {
    item.id(host).unwrap_or("").to_string()
}

fn pattern_matches_item(host: &dyn Host, patterns: &[&str], item_key: ItemKey, item_id: &str) -> bool {
    if engine::matches_plain(patterns, item_id) {
        return true;
    }
    let tags = host.tags();
    for tp in engine::tag_patterns(patterns) {
        let Ok(id) = Identifier::parse(tp) else { continue };
        if let Some(tk) = tags.key(&id) {
            if tags.is_in_tag(item_key, tk.typed::<ItemKey>()) == Some(true) {
                return true;
            }
        }
    }
    false
}

fn pattern_matches_block(host: &dyn Host, patterns: &[&str], block: BlockKey, block_id: &str) -> bool {
    if engine::matches_plain(patterns, block_id) {
        return true;
    }
    let tags = host.tags();
    for tp in engine::tag_patterns(patterns) {
        let Ok(id) = Identifier::parse(tp) else { continue };
        if let Some(tk) = tags.key(&id) {
            if tags.block_in_tag(block, tk.typed::<BlockKey>()) == Some(true) {
                return true;
            }
        }
    }
    false
}

fn pattern_matches_entity(host: &dyn Host, patterns: &[&str], entity_type: &str) -> bool {
    if engine::matches_plain(patterns, entity_type) {
        return true;
    }
    let tag_pats = engine::tag_patterns(patterns);
    if tag_pats.is_empty() {
        return false;
    }
    if let Some(entry) = host.registry_entry("minecraft:entity_type", entity_type) {
        for tp in &tag_pats {
            if host.registry_entry_in_tag(&entry, tp).unwrap_or(false) {
                return true;
            }
        }
    }
    let tags = host.tags();
    for tp in &tag_pats {
        let (Ok(reg), Ok(tid)) = (Identifier::parse("minecraft:entity_type"), Identifier::parse(tp)) else { continue };
        if let TagMembers::Members(ids) = tags.registry_tag(&reg, &tid) {
            if ids.iter().any(|id| id.as_str() == entity_type) {
                return true;
            }
        }
    }
    false
}

fn run_as(host: &mut dyn ServerHost, player: PlayerRef, cmd: &str) {
    let _ = player
        .entity()
        .run_command_with_output(host, cmd, PermissionLevel::Gamemasters, true);
}

fn give_grants(host: &mut dyn ServerHost, player: PlayerRef, out: &engine::AdvanceOutcome) {
    for g in &out.grants {
        if let Some((item, count)) = &g.item {
            if *count > 0 {
                run_as(host, player, &format!("give @s {item} {count}"));
            }
        }
        if g.xp > 0 {
            let _ = player.give_experience_points(host, g.xp);
        }
    }
}

fn notify_outcome(host: &mut dyn ServerHost, player: PlayerRef, out: &engine::AdvanceOutcome) {
    for cid in &out.completed_ids {
        if let Some(qi) = quest::find_quest(quests_gen::QUESTS, cid) {
            let q = &quests_gen::QUESTS[qi];
            let _ = player.tell(host, Text::literal(format!("§a[QuestCore] 任务完成：{}", q.title)));
            let _ = player.tell(host, Text::translate("questcore.msg.reward_hint", vec![]));
        }
    }
    if let Some(at) = &out.auto_tracked {
        if let Some(qi) = quest::find_quest(quests_gen::QUESTS, at) {
            let _ = player.tell(
                host,
                Text::translate(
                    "questcore.msg.auto_track",
                    vec![Text::literal(quests_gen::QUESTS[qi].title.to_string())],
                ),
            );
        }
    }
}

fn matrix_for(kind: quest::ObjKind, mut hit: impl FnMut(&quest::ObjectiveDef) -> bool) -> Vec<Vec<bool>> {
    quests_gen::QUESTS
        .iter()
        .map(|q| q.objectives.iter().map(|o| o.kind == kind && hit(o)).collect())
        .collect()
}

fn commit_matrix(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    kind: quest::ObjKind,
    amount: u32,
    matrix: Vec<Vec<bool>>,
) {
    if amount == 0 {
        return;
    }
    let Some(mut st) = state_get(host, player) else { return };
    let out = engine::advance_with_matches(&mut st, kind, amount, &matrix);
    if out.changed {
        state_set(host, player, st);
        give_grants(host, player, &out);
        notify_outcome(host, player, &out);
    }
}

fn apply_event_items(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    kind: quest::ObjKind,
    item_key: ItemKey,
    amount: u32,
) {
    let id = item_id_of(host, item_key);
    let matrix = matrix_for(kind, |o| pattern_matches_item(host, o.patterns, item_key, &id));
    commit_matrix(host, player, kind, amount, matrix);
}

// ============================================================================
// 命令
// ============================================================================

fn arg_str(inv: &CommandInvocation, name: &str) -> Option<String> {
    match inv.argument(name) {
        Some(CommandArgumentValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn err_text(msg: impl Into<String>) -> Box<Text> {
    Box::new(Text::literal(msg.into()))
}

fn apply_hud_action(host: &mut dyn ClientHost, action: &str) -> Option<i32> {
    let act = action.trim().to_ascii_lowercase();
    match act.as_str() {
        "collapse" | "fold" | "1" => set_hud_collapsed_client(host, true),
        "expand" | "open" | "0" => set_hud_collapsed_client(host, false),
        "toggle" | "" => {
            let next = toggle_hud_collapsed_client(host);
            let msg = if next { "已折叠任务 HUD（再按 H 或 /qc hud expand 展开）" } else { "已展开任务 HUD" };
            let _ = host.chat_line(Text::literal(format!("§b[QuestCore] {msg}")));
            return Some(1);
        }
        _ => {
            let _ = host.chat_line(Text::literal("§e用法: /qc hud collapse | expand | toggle"));
            return None;
        }
    }
    let msg = if hud_collapsed_setting(host) { "已折叠任务 HUD" } else { "已展开任务 HUD" };
    let _ = host.chat_line(Text::literal(format!("§b[QuestCore] {msg}")));
    Some(1)
}

fn run_server_cmd(
    host: &mut dyn ServerHost,
    _src: &CommandSource,
    inv: &CommandInvocation,
) -> Result<i32, Box<Text>> {
    let Some(player) = inv.player() else {
        return Err(err_text("questcore: 请由玩家执行此命令"));
    };
    let sub = inv.literals.get(1).map(String::as_str).unwrap_or("");
    let Some(mut st) = state_get(host, player) else {
        return Err(err_text("questcore: 进度附件尚未就绪"));
    };

    match sub {
        "track" => {
            let raw = arg_str(inv, "id").unwrap_or_default();
            match engine::track(&mut st, &raw) {
                Ok(title) => {
                    state_set(host, player, st);
                    let _ = player.tell(
                        host,
                        Text::translate("questcore.msg.tracked", vec![Text::literal(title)]),
                    );
                    Ok(1)
                }
                Err(e) => Err(err_text(e)),
            }
        }
        "untrack" => {
            engine::untrack(&mut st);
            state_set(host, player, st);
            let _ = player.tell(host, Text::translate("questcore.msg.untracked", vec![]));
            Ok(1)
        }
        "progress" => {
            let done = st.done_count(quests_gen::QUESTS.len());
            let _ = player.tell(host, Text::literal(format!("§b[QuestCore] 已完成 {done}/{}", quests_gen::QUESTS.len())));
            let lines = engine::hud_summary(&st);
            if lines.is_empty() {
                let _ = player.tell(host, Text::literal("  当前没有可自动追踪的任务。"));
            }
            for l in lines {
                let _ = player.tell(host, Text::literal(format!("  {}", l.text)));
            }
            Ok(1)
        }
        "list" => {
            let _ = player.tell(host, Text::literal("§b[QuestCore] 任务列表："));
            for (qi, q) in quests_gen::QUESTS.iter().enumerate() {
                let st_label = engine::status_label(engine::status_of(&st, qi));
                let _ = player.tell(host, Text::literal(format!("  {} [{}] {} ({})", q.id, st_label, q.title, q.category)));
            }
            Ok(1)
        }
        _ => {
            let _ = player.tell(
                host,
                Text::literal("用法: /questcore track <id> | untrack | progress | list；/qc 开任务书；/qc hud collapse|expand 折叠/展开HUD"),
            );
            Ok(1)
        }
    }
}

fn register_client_commands_impl(event: &mut RegisterClientCommandsEvent<'_>) {
    // 开屏根节点：`/g` `/qc` `/questcore` 本地开屏（支持子节点 `hud ...` 本地切换折叠）。
    for name in ["questcore", "qc", "g"] {
        event.commands.push(Command::new(name).executes_client(|host, _inv| {
            if host.mod_screen() != Some(SCREEN) {
                host.mod_screen_open(SCREEN);
            }
            Some(1)
        }));
        // Command::new 仅接受 &'static str，静态展开三个字面量根名。
        let spec: &'static str = match name {
            "qc" => "qc hud <action:string>",
            "g" => "g hud <action:string>",
            _ => "questcore hud <action:string>",
        };
        event
            .commands
            .push(Command::new(spec).executes_client(|host, inv| {
                let action = arg_str(inv, "action").unwrap_or_else(|| "toggle".to_string());
                apply_hud_action(host, &action)
            }));
        let bare: &'static str = match name {
            "qc" => "qc hud",
            "g" => "g hud",
            _ => "questcore hud",
        };
        event
            .commands
            .push(Command::new(bare).executes_client(|host, _inv| {
                apply_hud_action(host, "toggle")
            }));
    }
}

// ============================================================================
// Mod 入口
// ============================================================================

#[derive(Default)]
pub struct QuestCore;

#[mod_api::sunrise_mod]
impl Hooks for QuestCore {
    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        for (spec, cell) in [
            (
                SettingSpec::toggle("hud_shown", "questcore.setting.hud_shown", true)
                    .tooltip("questcore.setting.hud_shown.tooltip"),
                &SET_HUD_SHOWN,
            ),
            (
                SettingSpec::toggle("hud_collapsed", "questcore.setting.hud_collapsed", false)
                    .tooltip("questcore.setting.hud_collapsed.tooltip"),
                &SET_HUD_COLLAPSED,
            ),
            (
                SettingSpec::toggle("hud_desc", "questcore.setting.hud_desc", true)
                    .tooltip("questcore.setting.hud_desc.tooltip"),
                &SET_HUD_DESC,
            ),
            (
                SettingSpec::toggle("big_text", "questcore.setting.big_text", false)
                    .tooltip("questcore.setting.big_text.tooltip"),
                &SET_BIG_TEXT,
            ),
            (
                SettingSpec::range("hud_scale", "questcore.setting.hud_scale", 0.8, 2.0, 0.1, 1.0)
                    .tooltip("questcore.setting.hud_scale.tooltip"),
                &SET_HUD_SCALE,
            ),
            (
                SettingSpec::range("hud_y_offset", "questcore.setting.hud_y_offset", 0.0, 160.0, 2.0, 52.0)
                    .tooltip("questcore.setting.hud_y_offset.tooltip"),
                &SET_HUD_Y_OFFSET,
            ),
        ] {
            if let Ok(k) = r.register_setting(spec) {
                let _ = cell.set(k);
            }
        }

        r.register_key_mapping(
            KeyRegistration::new("open_book", "key.keyboard.k")
                .label("questcore.key.open_book")
                .category("questcore.key.category")
                .context(KeyConflictContext::Universal),
        );
        r.register_key_mapping(
            KeyRegistration::new("toggle_hud", "key.keyboard.h")
                .label("questcore.key.toggle_hud")
                .category("questcore.key.category")
                .context(KeyConflictContext::InGame),
        );

        if let Ok(k) = r.register_attachment_type(
            AttachmentDescriptor::new("questcore:progress", PlayerQuestState::default)
                .serialize(AttachmentCodec { encode: encode_state, decode: decode_state })
                .sync(AttachmentSyncCodec { encode: sync_encode, decode: decode_state })
                .copy_on_death(),
        ) {
            let _ = PROGRESS_KEY.set(k);
        }
    }

    fn register_commands(&self, _host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        event.commands.push(
            Command::new("questcore track <id:string>").executes(run_server_cmd),
        );
        event.commands.push(Command::new("questcore untrack").executes(run_server_cmd));
        event.commands.push(Command::new("questcore progress").executes(run_server_cmd));
        event.commands.push(Command::new("questcore list").executes(run_server_cmd));
        event.commands.push(Command::new("questcore").executes(run_server_cmd));
        event.commands.push(Command::new("qc").executes(run_server_cmd));
    }

    fn register_client_commands(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut RegisterClientCommandsEvent<'_>,
    ) {
        register_client_commands_impl(event);
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        if let Some(p) = host.player(event.player) {
            if let Some(mut st) = state_get(host, p) {
                engine::ensure_valid_tracking(&mut st);
                state_set(host, p, st);
                let _ = p.tell(
                    host,
                    Text::literal("§b[QuestCore] 任务核心已就绪：K 打开任务书，H 折叠/展开 HUD，或输入 /g。"),
                );
            }
        }
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPreEvent) {
        CLIENT_TICK.fetch_add(1, Ordering::Relaxed);

        // 键位映射消费点击（K 开/关任务书，H 折叠/展开 HUD；支持 Controls 改键与触控键绑定）
        let (ok_open, clicked_open) = drain_mapping_clicks(host, "open_book", &KEY_OPEN_CACHE);
        let (ok_hud, clicked_hud) = drain_mapping_clicks(host, "toggle_hud", &KEY_HUD_CACHE);
        let _ = (ok_open, ok_hud);

        if clicked_open {
            trigger_book_toggle(host);
        }
        if clicked_hud {
            trigger_hud_toggle(host, true);
        }

        if CLOSE_SCREEN.swap(false, Ordering::Relaxed) && host.mod_screen() == Some(SCREEN) {
            host.mod_screen_close(SCREEN);
        }
        let cmds: Vec<String> = PENDING_CMDS
            .lock()
            .ok()
            .map(|mut q| {
                let n = q.len().min(2);
                q.drain(..n).collect()
            })
            .unwrap_or_default();
        // 开屏在世界里（local_player 存在）照常发送给服务端；不在世界里就不发。
        if host.local_player().is_some() {
            for c in cmds {
                let _ = host.send_chat(&c);
            }
        }

        // ★ 核心修复：绝不因打开 Screen（host.playing() == false）清空缓存。
        // 只按 local_player 是否存在判断；附件尚未同步到时保留上次已知副本。
        refresh_client_cache(host);
    }

    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        // 双保险：物理键盘与触控自定义按键都会进 `key_input` → `input_key`（见 touch_mod_keys.rs）。
        // 与 `consume_click` 通过 `LAST_*_TRIGGER_TICK` 做 3 tick 内去重，保证一次按键只切换一次。
        if event.action != KeyAction::Press {
            return;
        }
        if event.key == "key.keyboard.k" {
            trigger_book_toggle(host);
        } else if event.key == "key.keyboard.h" && host.local_player().is_some() {
            trigger_hud_toggle(host, true);
        }
    }

    fn mouse_button_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut MouseButtonPreEvent,
    ) -> Flow {
        // 游戏内 HUD 鼠标点击钩子（仅在无屏幕打开的游戏世界内生效）。
        if !host.playing() || event.button != 0 {
            return Flow::Continue;
        }
        if !setting_bool(&SET_HUD_SHOWN, host, true) {
            return Flow::Continue;
        }
        let now = CLIENT_TICK.load(Ordering::Relaxed);
        if now.wrapping_sub(LAST_MOUSE_HUD_TOGGLE.load(Ordering::Relaxed)) < 8 {
            return Flow::Continue;
        }
        let cursor = host.cursor();
        let hit = screen::hud_hit_test(host, cursor);
        if hit {
            // press 与 release 都会进来，只在按下沿响应，配合 8 tick 防抖防误触。
            if event.pressed {
                LAST_MOUSE_HUD_TOGGLE.store(now, Ordering::Relaxed);
                let next = toggle_hud_collapsed_client(host);
                let msg = if next { "任务 HUD 已折叠" } else { "任务 HUD 已展开" };
                show_banner(msg);
                let _ = host.chat_line(Text::literal(format!("§7[QuestCore] {msg}")));
            }
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn item_picked_up_post(&self, host: &mut dyn ServerHost, event: &mut ItemPickedUpPostEvent<'_>) {
        let orig = event.original.count();
        let rem = event.remaining.as_ref().map(|s| s.count()).unwrap_or(0);
        let taken = orig.saturating_sub(rem);
        if taken == 0 {
            return;
        }
        let Some(p) = host.player(event.player) else { return };
        let item = event.original.item();
        apply_event_items(host, p, quest::ObjKind::Collect, item, taken);
    }

    fn item_crafted(&self, host: &mut dyn ServerHost, event: &mut ItemCraftedEvent<'_>) {
        let Some(p) = host.player(event.player) else { return };
        let n = event.stack.count().max(1);
        apply_event_items(host, p, quest::ObjKind::Craft, event.stack.item(), n);
    }

    fn player_destroyed_block(&self, host: HostSide<'_>, event: &mut PlayerDestroyedBlockEvent) {
        let HostSide::Server(h) = host else { return };
        let Some(p) = h.players().acting_player() else { return };
        let block_key = event.state.block();
        let bid = block_key.id(h).unwrap_or("").to_string();
        let matrix = matrix_for(quest::ObjKind::Break, |o| pattern_matches_block(h, o.patterns, block_key, &bid));
        commit_matrix(h, p, quest::ObjKind::Break, 1, matrix);
    }

    fn living_death_post(&self, host: &mut dyn ServerHost, event: &mut LivingDeathPostEvent<'_>) {
        if event.kind == "minecraft:player" || event.player.is_some() {
            return;
        }
        let killer_uuid = event.credited_player.or_else(|| {
            if event.attacker == 0 {
                return None;
            }
            let e = host.entity(event.attacker)?;
            e.uuid(host)
        });
        let Some(u) = killer_uuid else { return };
        let Some(p) = host.player(u) else { return };
        let ekind = event.kind.to_string();
        let matrix = matrix_for(quest::ObjKind::Kill, |o| pattern_matches_entity(host, o.patterns, &ekind));
        commit_matrix(host, p, quest::ObjKind::Kill, 1, matrix);
    }

    fn render_gui_post(&self, host: &dyn ClientHost, event: &mut RenderGuiPostEvent<'_>) {
        if !setting_bool(&SET_HUD_SHOWN, host, true) {
            return;
        }
        // 游戏世界内、或没有打开 Screen 时画 HUD（打开任务书时不再重复画 HUD 以免叠在界面上）
        if host.local_player().is_none() || host.mod_screen() == Some(SCREEN) {
            return;
        }
        if !host.playing() {
            return;
        }
        let st = ui_state_snapshot();
        let show_desc = setting_bool(&SET_HUD_DESC, host, true);
        let scale = (setting_f64(&SET_HUD_SCALE, host, 1.0) as f32).clamp(0.8, 2.0);
        let y_offset = (setting_f64(&SET_HUD_Y_OFFSET, host, 52.0) as f32).clamp(0.0, 160.0);
        screen::draw_hud(host, &mut *event.draw, st.as_ref(), show_desc, scale, y_offset);
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(SCREEN) && event.screen.mod_screen != Some(SCREEN) {
            return;
        }
        let st = ui_state_snapshot();
        screen::draw_screen(host, &mut *event.draw, event.screen.mouse, st.as_ref());
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN) && event.screen.mod_screen != Some(SCREEN) {
            return Flow::Continue;
        }
        if event.button == 0 {
            let m = event.screen.mouse;
            screen::pointer_down(m[0], m[1]);
        }
        Flow::Cancel
    }

    fn screen_mouse_dragged_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseDraggedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN) && event.screen.mod_screen != Some(SCREEN) {
            return Flow::Continue;
        }
        screen::pointer_drag(event.delta[0], event.delta[1]);
        Flow::Cancel
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN) && event.screen.mod_screen != Some(SCREEN) {
            return Flow::Continue;
        }
        if event.button == 0 {
            let m = event.screen.mouse;
            screen::pointer_up(m[0], m[1]);
        }
        Flow::Cancel
    }

    fn screen_mouse_scrolled_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseScrolledPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN) && event.screen.mod_screen != Some(SCREEN) {
            return Flow::Continue;
        }
        let dy = event.scroll[1];
        if dy.abs() > 0.001 {
            screen::scroll_by((-dy as f32) * 36.0, event.screen.mouse);
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn screen_key_pressed_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN) && event.screen.mod_screen != Some(SCREEN) {
            return Flow::Continue;
        }
        if event.key == "key.keyboard.escape" || (event.key == "key.keyboard.k" && !event.repeat) {
            request_close();
            return Flow::Cancel;
        }
        Flow::Continue
    }
}
