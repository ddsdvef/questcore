//! QuestCore —— 纯 `mod_api` 通用任务核心模组（Starling 0.9.3 / Sunrise 26.3）。
//!
//! 数据与引擎分离：任务内容定义在 `data/questcore/quests/*.json`，由 `tools/gen_quests_rs.py`
//! 生成 `src/quests_gen.rs` 静态表（满足官方预编译禁用 `include!` 的红线）。
//! 模块分工：
//! - `quest` / `quests_gen`：任务静态定义（引擎不内嵌具体任务内容）
//! - `state` / `persist`：玩家进度状态与紧凑字节编解码
//! - `engine`：前置依赖、进度推进、奖励清单、自动追踪（纯逻辑，可单测）
//! - `screen`：右上角 HUD 与触屏优先任务书界面

#![deny(unsafe_code)]

mod engine;
mod persist;
mod quest;
mod quests_gen;
mod screen;
mod state;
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
// 附件：进度持久化 + 同步 + copy_on_death
// ============================================================================

static PROGRESS_KEY: OnceLock<AttachmentKey<PlayerQuestState>> = OnceLock::new();

fn get_int(c: &Compound, k: &str) -> Option<i32> {
    match c.get(&k.into()) {
        Some(Tag::Int(n)) => Some(*n),
        _ => None,
    }
}

fn get_bytes(c: &Compound, k: &str) -> Option<Vec<u8>> {
    match c.get(&k.into()) {
        Some(Tag::ByteArray(b)) => Some(b.clone()),
        _ => None,
    }
}

fn encode_state(st: &PlayerQuestState, _cx: &CodecContext) -> Result<Option<Compound>, AttachmentError> {
    Ok(Some(
        [
            ("v".into(), Tag::Int(persist::FORMAT_VERSION)),
            ("trk".into(), Tag::Int(i32::from(st.tracked))),
            ("dat".into(), Tag::ByteArray(persist::encode_bytes(st))),
        ]
        .into(),
    ))
}

fn decode_state(c: &Compound, _cx: &CodecContext) -> Result<PlayerQuestState, AttachmentError> {
    if get_int(c, "v") != Some(persist::FORMAT_VERSION) {
        return Err(AttachmentError::Decode);
    }
    let trk = get_int(c, "trk").unwrap_or(0).clamp(0, i32::from(u16::MAX)) as u16;
    let bytes = get_bytes(c, "dat").unwrap_or_default();
    let mut st = persist::decode_bytes(&bytes, trk).ok_or(AttachmentError::Decode)?;
    st.trim_to(quests_gen::QUESTS.len());
    Ok(st)
}

fn sync_encode(
    st: &PlayerQuestState,
    cx: &CodecContext,
    _initial: bool,
) -> Result<Option<Compound>, AttachmentError> {
    encode_state(st, cx)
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
            let _ = k.sync_data(host, holder_of(p));
        }
    }
}

fn client_state(host: &mut dyn ClientHost) -> Option<PlayerQuestState> {
    let p = host.local_player()?;
    PROGRESS_KEY
        .get()?
        .get(host, holder_of(p), |v| v.clone())
        .ok()
}

// ============================================================================
// 设置项（全部在 HUD / 屏幕里真实读取）
// ============================================================================

static SET_HUD_SHOWN: OnceLock<SettingKey> = OnceLock::new();
static SET_HUD_DESC: OnceLock<SettingKey> = OnceLock::new();
static SET_BIG_TEXT: OnceLock<SettingKey> = OnceLock::new();
static SET_HUD_SCALE: OnceLock<SettingKey> = OnceLock::new();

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

// ============================================================================
// 客户端共享缓存与异步队列
// ============================================================================

static CLIENT_STATE: Mutex<Option<PlayerQuestState>> = Mutex::new(None);
static CLIENT_BANNER: Mutex<Option<(String, u32)>> = Mutex::new(None);
static PENDING_CMDS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static CLOSE_SCREEN: AtomicBool = AtomicBool::new(false);
static CLIENT_TICK: AtomicU32 = AtomicU32::new(0);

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

// ============================================================================
// 服务端目标匹配与推进（所有事件走同一入口，奖励发放完全一致）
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
    // 主路径：Host::registry_entry + registry_entry_in_tag（官方公开 KeysHost 接口）
    if let Some(entry) = host.registry_entry("minecraft:entity_type", entity_type) {
        for tp in &tag_pats {
            if host.registry_entry_in_tag(&entry, tp).unwrap_or(false) {
                return true;
            }
        }
    }
    // 兜底路径：通用 registry_tag 列表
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

/// 统一提交入口：纯引擎推进 → 有变化才写附件/同步 → 发奖励 → 发提示。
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
                        Text::translate("questcore.msg.tracked", vec![Text::literal(title.to_string())]),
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
            let _ = player.tell(host, Text::literal("§b[QuestCore] 当前追踪进度："));
            for l in engine::hud_summary(&st) {
                let _ = player.tell(host, Text::literal(format!("  {}", l.text)));
            }
            Ok(1)
        }
        "list" => {
            let _ = player.tell(host, Text::literal("§b[QuestCore] 任务列表："));
            for (qi, q) in quests_gen::QUESTS.iter().enumerate() {
                let st_label = engine::status_label(engine::status_of(&st, qi));
                let _ = player.tell(host, Text::literal(format!("  {} [{}] {}", q.id, st_label, q.title)));
            }
            Ok(1)
        }
        _ => {
            let _ = player.tell(
                host,
                Text::literal("用法: /questcore track <id> | untrack | progress | list；输入 /g 或 /qc 打开任务书"),
            );
            Ok(1)
        }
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
        ] {
            if let Ok(k) = r.register_setting(spec) {
                let _ = cell.set(k);
            }
        }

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
        // 参数用 `string` 而非 `word`：Brigadier 的 word 不允许冒号，`questcore:mine_stone` 会被拒。
        event.commands.push(
            Command::new("questcore track <id:string>").executes(run_server_cmd),
        );
        event.commands.push(Command::new("questcore untrack").executes(run_server_cmd));
        event.commands.push(Command::new("questcore progress").executes(run_server_cmd));
        event.commands.push(Command::new("questcore list").executes(run_server_cmd));
        event.commands.push(Command::new("questcore").executes(run_server_cmd));
        // 若 `/qc` 从非聊天路径（如函数/命令方块）来到服务端，给出与 `/questcore` 一致的用法提示。
        event.commands.push(Command::new("qc").executes(run_server_cmd));
    }

    fn register_client_commands(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut RegisterClientCommandsEvent<'_>,
    ) {
        // 客户端只注册「无 track 子节点」的开屏叶节点（官方 register_client_commands 文档保证：
        // 客户端与服务器分支可共享根但运行在各自 dispatcher，只有客户端不认识的参数才转发服务端）。
        // 因此绝不在这里注册 `questcore track`——否则会劫持 `/questcore track xxx` 或被 send_chat 重入。
        for name in ["questcore", "qc", "g"] {
            event.commands.push(Command::new(name).executes_client(|host, _inv| {
                if host.mod_screen() != Some(SCREEN) {
                    host.mod_screen_open(SCREEN);
                }
                Some(1)
            }));
        }
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        if let Some(p) = host.player(event.player) {
            if let Some(mut st) = state_get(host, p) {
                if st.tracked_index().is_none() {
                    if let Some(qi) = engine::first_active(&st) {
                        st.set_tracked(Some(qi));
                    }
                }
                state_set(host, p, st);
                let _ = p.tell(
                    host,
                    Text::literal("§b[QuestCore] 任务核心已就绪：右上角查看进度，输入 /g 打开任务书。"),
                );
            }
        }
    }

    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        if event.action == KeyAction::Press && event.key == "key.keyboard.k" && host.playing() {
            if host.mod_screen() == Some(SCREEN) {
                host.mod_screen_close(SCREEN);
            } else {
                host.mod_screen_open(SCREEN);
            }
        }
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
        // 优先用引擎给出的击杀归属玩家；没有归属时（如摔死/烧死但由玩家点燃）才看攻击者 UUID。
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

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPreEvent) {
        CLIENT_TICK.fetch_add(1, Ordering::Relaxed);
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
        if host.playing() {
            for c in cmds {
                let _ = host.send_chat(&c);
            }
            if let Some(st) = client_state(host) {
                if let Ok(mut g) = CLIENT_STATE.lock() {
                    *g = Some(st);
                }
            }
        } else if let Ok(mut g) = CLIENT_STATE.lock() {
            *g = None;
        }
    }

    fn render_gui_post(&self, host: &dyn ClientHost, event: &mut RenderGuiPostEvent<'_>) {
        if !host.playing() || !setting_bool(&SET_HUD_SHOWN, host, true) {
            return;
        }
        if host.mod_screen() == Some(SCREEN) {
            return;
        }
        let st = CLIENT_STATE.lock().ok().and_then(|g| g.clone());
        let show_desc = setting_bool(&SET_HUD_DESC, host, true);
        let scale = (setting_f64(&SET_HUD_SCALE, host, 1.0) as f32).clamp(0.8, 2.0);
        screen::draw_hud(host, &mut *event.draw, st.as_ref(), show_desc, scale);
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(SCREEN) && event.screen.mod_screen != Some(SCREEN) {
            return;
        }
        let st = CLIENT_STATE.lock().ok().and_then(|g| g.clone());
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
            screen::scroll_by((-dy as f32) * 36.0);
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
