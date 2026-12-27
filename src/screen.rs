//! 右上角 HUD（`render_gui_post`）与触屏优先任务书界面（`screen_render_post`）。
//!
//! 触屏交互原则（对照 starguide `src/screen.rs`）：
//! - press 只记录按下位置与候选目标，不立即执行命令；
//! - drag 累计位移，超过阈值进入滚动并取消候选点击；
//! - release 时位移足够小且松手点仍在原目标矩形内，才真正触发动作；
//! - 所有动作只写 `queue_cmd` / `request_close` 队列，由 `client_tick_pre` 执行；
//! - 列表区域用 `with_scissor` 裁剪，命中测试同样限制在列表可视矩形内。

use std::sync::Mutex;

use mod_api::*;

use crate::engine::{self, QuestStatus};
use crate::quest::{ObjKind, QuestDef};
use crate::state::PlayerQuestState;
use crate::{big_text_enabled, banner_now, queue_cmd, request_close, show_banner};

// ============================================================================
// 视觉常量（0xAARRGGBB）
// ============================================================================

const COL_BG: u32 = 0xCC101420;
const COL_PANEL: u32 = 0xF0181E2C;
const COL_ROW: u32 = 0xFF222A3C;
const COL_ROW_HOVER: u32 = 0xFF2B3550;
const COL_ROW_TRACKED: u32 = 0xFF2C3540;
const COL_BORDER: u32 = 0xFF3C4864;
const COL_ACCENT: u32 = 0xFFFFD166;
const COL_TEXT: u32 = 0xFFF2F4F8;
const COL_DIM: u32 = 0xFFAAB4C8;
const COL_LOCKED: u32 = 0xFF7E889C;
const COL_GREEN: u32 = 0xFF6CE58B;
const COL_CYAN: u32 = 0xFF67D4FF;
const COL_BAR_BG: u32 = 0xFF101622;
const COL_BTN: u32 = 0xFF2C3E5E;
const COL_BTN_RED: u32 = 0xFF5A2B36;

// ============================================================================
// ScaleDraw：大字模式等比缩放包装（与 starguide 一致）
// ============================================================================

struct ScaleDraw<'a> {
    inner: &'a mut dyn DrawContext,
    s: f32,
}

impl<'a> DrawContext for ScaleDraw<'a> {
    fn size(&self) -> [f32; 2] {
        let [w, h] = self.inner.size();
        [w / self.s, h / self.s]
    }

    fn text_width(&self, text: &str) -> f32 {
        self.inner.text_width(text)
    }

    fn text(&mut self, text: &str, at: [f32; 2], argb: u32, shadow: bool) {
        let s = self.s;
        self.inner.text_scaled(text, [at[0] * s, at[1] * s], s, argb, shadow);
    }

    fn text_scaled(&mut self, text: &str, at: [f32; 2], scale: f32, argb: u32, shadow: bool) {
        self.inner
            .text_scaled(text, [at[0] * self.s, at[1] * self.s], scale * self.s, argb, shadow);
    }

    fn fill(&mut self, rect: [f32; 4], argb: u32) {
        let s = self.s;
        self.inner.fill([rect[0] * s, rect[1] * s, rect[2] * s, rect[3] * s], argb);
    }

    fn fill_gradient(&mut self, rect: [f32; 4], top: u32, bottom: u32) {
        let s = self.s;
        self.inner.fill_gradient(
            [rect[0] * s, rect[1] * s, rect[2] * s, rect[3] * s],
            top,
            bottom,
        );
    }

    fn quad(&mut self, points: [[f32; 2]; 4], argb: u32) {
        let s = self.s;
        self.inner.quad(points.map(|p| [p[0] * s, p[1] * s]), argb);
    }

    fn item(&mut self, item: ItemKey, at: [f32; 2], size: f32) -> bool {
        self.inner.item(item, [at[0] * self.s, at[1] * self.s], size * self.s)
    }

    fn with_scissor(
        &mut self,
        rect: [f32; 4],
        draw: &mut dyn FnMut(&mut dyn DrawContext),
    ) -> Result<(), GuiClipRefusal> {
        let s = self.s;
        self.inner.with_scissor(
            [rect[0] * s, rect[1] * s, rect[2] * s, rect[3] * s],
            &mut |d| {
                let mut sub = ScaleDraw { inner: d, s };
                draw(&mut sub);
            },
        )
    }

    fn gui_tooltip(&mut self, lines: &[Text], at: [f32; 2]) -> Result<(), TextFormError> {
        self.inner.gui_tooltip(lines, [at[0] * self.s, at[1] * self.s])
    }
}

// ============================================================================
// 绘制与排版辅助
// ============================================================================

fn item_key_of(host: &dyn Host, id: &str) -> Option<ItemKey> {
    let ident = Identifier::parse(id).ok()?;
    host.item_key(&ident)
}

fn fill_r(draw: &mut dyn DrawContext, r: [f32; 4], argb: u32) {
    if r[2] > 0.0 && r[3] > 0.0 {
        draw.fill(r, argb);
    }
}

fn border_r(draw: &mut dyn DrawContext, r: [f32; 4], argb: u32) {
    let [x, y, w, h] = r;
    draw.fill([x, y, w, 1.0], argb);
    draw.fill([x, y + h - 1.0, w, 1.0], argb);
    draw.fill([x, y, 1.0, h], argb);
    draw.fill([x + w - 1.0, y, 1.0, h], argb);
}

fn hit(r: [f32; 4], x: f32, y: f32) -> bool {
    x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3]
}

/// 按像素宽度截断，超出补 `…`。
fn fit_text(draw: &dyn DrawContext, s: &str, max_w: f32) -> String {
    if max_w <= 4.0 {
        return String::new();
    }
    if draw.text_width(s) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        let next = format!("{out}{ch}…");
        if draw.text_width(&next) > max_w {
            break;
        }
        out.push(ch);
    }
    format!("{out}…")
}

/// 中英文混排按像素宽度换行，最多 `max_lines` 行。
fn wrap_cn(draw: &dyn DrawContext, s: &str, max_w: f32, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch == '\n' {
            lines.push(std::mem::take(&mut cur));
            if lines.len() >= max_lines {
                return lines;
            }
            continue;
        }
        let next = format!("{cur}{ch}");
        if !cur.is_empty() && draw.text_width(&next) > max_w {
            lines.push(std::mem::take(&mut cur));
            if lines.len() >= max_lines {
                let last = lines.len() - 1;
                lines[last] = fit_text(draw, &format!("{}{}", lines[last], ch), max_w);
                return lines;
            }
            cur.push(ch);
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() && lines.len() < max_lines {
        lines.push(cur);
    }
    lines
}

fn reward_text(q: &QuestDef) -> String {
    let mut parts: Vec<String> = Vec::new();
    for r in q.rewards {
        match r.kind {
            crate::quest::RewardKind::Item => {
                let short = r.id.rsplit(':').next().unwrap_or(r.id);
                parts.push(format!("{short}×{}", r.amount));
            }
            crate::quest::RewardKind::Xp => parts.push(format!("经验{}", r.amount)),
        }
    }
    if parts.is_empty() { "无".into() } else { parts.join("、") }
}

fn objective_line_text(q: &QuestDef, counts: &[u32], oi: usize) -> String {
    let Some(o) = q.objectives.get(oi) else { return String::new() };
    let label = if o.label.is_empty() { o.kind.verb_zh() } else { o.label };
    let c = counts.get(oi).copied().unwrap_or(0).min(o.count);
    format!("{}: {} {}/{}", o.kind.verb_zh(), label, c, o.count)
}

// ============================================================================
// HUD（右上角：标题 + 进度 x/y + 一行描述）
// ============================================================================

pub(crate) fn draw_hud(
    host: &dyn ClientHost,
    raw_draw: &mut dyn DrawContext,
    st: Option<&PlayerQuestState>,
    show_desc: bool,
    scale: f32,
) {
    let big = big_text_enabled(host);
    let s = scale.clamp(0.8, 2.0) * if big { 1.1 } else { 1.0 };
    let mut sd = ScaleDraw { inner: raw_draw, s };
    let draw = &mut sd;
    let [sw, sh] = draw.size();

    let default_st;
    let st = match st {
        Some(v) => v,
        None => {
            default_st = crate::state::PlayerQuestState::default();
            &default_st
        }
    };

    let Some(qi) = engine::tracked_quest_index(st) else {
        let txt = "✔ 全部任务已完成";
        let w = draw.text_width(txt) + 20.0;
        let [x, y] = [sw - w - 8.0, 6.0];
        fill_r(draw, [x, y, w, 22.0], COL_BG);
        draw.text(txt, [x + 10.0, y + 6.0], COL_GREEN, true);
        return;
    };
    let q = &quests_gen::QUESTS[qi];
    let counts = engine::counts_or_zero(st, qi);
    let tracked_explicit = st.tracked_index() == Some(qi);

    // 计算面板宽度（标题、目标行、描述行的最大宽度，夹在合理范围）
    let mut content_w = draw.text_width(q.title) + 26.0;
    for (oi, o) in q.objectives.iter().enumerate() {
        let line = objective_line_text(q, &counts, oi);
        let w = draw.text_width(&line) + 22.0;
        if w > content_w {
            content_w = w;
        }
        let _ = o;
    }
    let desc_w_limit = 210.0f32.max(content_w);
    let desc_lines = if show_desc && !q.desc.is_empty() {
        wrap_cn(draw, q.desc, desc_w_limit - 16.0, 2)
    } else {
        Vec::new()
    };
    for l in &desc_lines {
        let w = draw.text_width(l) + 20.0;
        if w > content_w {
            content_w = w;
        }
    }
    let pw = content_w.clamp(150.0, (sw * 0.62).max(150.0));

    // 计算面板高度
    let header_h = 20.0;
    let row_h = 15.0;
    let desc_h = desc_lines.len() as f32 * 13.0;
    let ph = (header_h + q.objectives.len() as f32 * row_h + desc_h + 11.0).min(sh * 0.5);
    let px = sw - pw - 8.0;
    let py = 6.0;

    fill_r(draw, [px, py, pw, ph], COL_BG);
    fill_r(draw, [px, py, 2.5, ph], COL_ACCENT);
    border_r(draw, [px, py, pw, ph], 0x50384458);

    // 标题行
    let title_prefix = if tracked_explicit { "◆ " } else { "◇ " };
    let title = format!("{title_prefix}{}", q.title);
    draw.text(&fit_text(draw, &title, pw - 12.0), [px + 7.0, py + 5.0], COL_ACCENT, true);

    let mut cy = py + header_h;
    let bottom_limit = py + ph - 4.0;
    for (oi, o) in q.objectives.iter().enumerate() {
        if cy + row_h > bottom_limit {
            break;
        }
        let c = counts.get(oi).copied().unwrap_or(0).min(o.count);
        let ratio = if o.count > 0 { c as f32 / o.count as f32 } else { 1.0 };
        let text = objective_line_text(q, &counts, oi);
        let col = if ratio >= 1.0 { COL_GREEN } else { COL_TEXT };
        draw.text(&fit_text(draw, &text, pw - 14.0), [px + 7.0, cy + 1.0], col, true);
        // 细进度条
        let bw = pw - 14.0;
        let by = cy + 13.5;
        fill_r(draw, [px + 7.0, by, bw, 1.8], COL_BAR_BG);
        if ratio > 0.0 {
            fill_r(draw, [px + 7.0, by, bw * ratio, 1.8], if ratio >= 1.0 { COL_GREEN } else { COL_CYAN });
        }
        let _ = o;
        cy += row_h;
    }

    if show_desc && !desc_lines.is_empty() && cy + 12.0 <= bottom_limit {
        cy += 1.0;
        for l in &desc_lines {
            if cy + 12.0 > bottom_limit {
                break;
            }
            draw.text(&fit_text(draw, l, pw - 12.0), [px + 7.0, cy], COL_DIM, true);
            cy += 13.0;
        }
    }
}

use crate::quests_gen;

// ============================================================================
// 任务书界面：交互状态机
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Close,
    Untrack,
    Row(usize),
}

#[derive(Default)]
struct UiState {
    was_open: bool,
    scroll: f32,
    max_scroll: f32,
    scale: f32,
    down_pos: Option<(f32, f32)>,
    down_target: Option<Target>,
    pressed_target: Option<Target>,
    moved: f32,
    dragging: bool,
    view_rect: [f32; 4],
    close_rect: [f32; 4],
    untrack_rect: [f32; 4],
    rows: Vec<(usize, [f32; 4])>,
}

static UI: Mutex<Option<UiState>> = Mutex::new(None);

fn with_ui<R>(f: impl FnOnce(&mut UiState) -> R) -> R {
    let mut guard = UI.lock().unwrap_or_else(|e| e.into_inner());
    let st = guard.get_or_insert_with(UiState::default);
    f(st)
}

fn target_rect(st: &UiState, t: Target) -> Option<[f32; 4]> {
    match t {
        Target::Close => Some(st.close_rect),
        Target::Untrack => Some(st.untrack_rect),
        Target::Row(qi) => st.rows.iter().find(|(q, _)| *q == qi).map(|(_, r)| *r),
    }
}

pub(crate) fn pointer_down(x: f32, y: f32) {
    with_ui(|u| {
        let lx = x / u.scale.max(0.01);
        let ly = y / u.scale.max(0.01);
        let mut target = None;
        if hit(u.close_rect, lx, ly) {
            target = Some(Target::Close);
        } else if hit(u.untrack_rect, lx, ly) {
            target = Some(Target::Untrack);
        } else if hit(u.view_rect, lx, ly) {
            for (qi, r) in &u.rows {
                if hit(*r, lx, ly) && hit(u.view_rect, lx, ly) {
                    target = Some(Target::Row(*qi));
                    break;
                }
            }
        }
        u.down_pos = Some((lx, ly));
        u.down_target = target;
        u.pressed_target = target;
        u.moved = 0.0;
        u.dragging = false;
    });
}

pub(crate) fn pointer_drag(dx: f32, dy: f32) {
    with_ui(|u| {
        let Some((_, _)) = u.down_pos else { return };
        let s = u.scale.max(0.01);
        let ldx = dx / s;
        let ldy = dy / s;
        u.moved += (ldx * ldx + ldy * ldy).sqrt();
        if u.moved > 7.0 {
            u.dragging = true;
            u.pressed_target = None;
        }
        if u.dragging {
            u.scroll = (u.scroll - ldy).clamp(0.0, u.max_scroll.max(0.0));
        }
    });
}

pub(crate) fn pointer_up(x: f32, y: f32) {
    let action = with_ui(|u| {
        let lx = x / u.scale.max(0.01);
        let ly = y / u.scale.max(0.01);
        let down_t = u.down_target.take();
        let moved = u.moved;
        let dragging = u.dragging;
        u.down_pos = None;
        u.pressed_target = None;
        u.dragging = false;
        u.moved = 0.0;

        if dragging || moved >= 10.0 {
            return None;
        }
        let t = down_t?;
        // 松手点必须仍在同一目标上，且（若是行）在可视裁剪区内
        let r = target_rect(u, t)?;
        if !hit(r, lx, ly) {
            return None;
        }
        if matches!(t, Target::Row(_)) && !hit(u.view_rect, lx, ly) {
            return None;
        }
        Some(t)
    });

    match action {
        Some(Target::Close) => request_close(),
        Some(Target::Untrack) => {
            queue_cmd("/questcore untrack");
            show_banner("已请求取消追踪");
        }
        Some(Target::Row(qi)) => {
            let Some(q) = engine::quests().get(qi) else { return };
            let cur = CLIENT_STATUS_SNAPSHOT
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .map(|st| engine::status_of(&st, qi))
                .unwrap_or(QuestStatus::Active);
            match cur {
                QuestStatus::Completed => {
                    show_banner(format!("「{}」已完成", q.title));
                }
                QuestStatus::Locked => {
                    let reqs: Vec<String> = q
                        .requires
                        .iter()
                        .map(|r| {
                            crate::quest::find_quest(engine::quests(), r)
                                .map(|i| engine::quests()[i].title.to_string())
                                .unwrap_or_else(|| (*r).to_string())
                        })
                        .collect();
                    show_banner(format!("未解锁：需先完成 {}", reqs.join("、")));
                }
                QuestStatus::Active => {
                    queue_cmd(format!("/questcore track {}", q.id));
                    show_banner(format!("已切换追踪：{}", q.title));
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn scroll_by(dy: f32) {
    with_ui(|u| {
        let s = u.scale.max(0.01);
        u.scroll = (u.scroll + dy / s).clamp(0.0, u.max_scroll.max(0.0));
    });
}

/// 缓存最近一次在 `draw_screen` 收到的状态副本，供输入回调判断解锁状态用。
static CLIENT_STATUS_SNAPSHOT: Mutex<Option<crate::state::PlayerQuestState>> = Mutex::new(None);

// ============================================================================
// 任务书界面：绘制
// ============================================================================

fn status_badge(st: QuestStatus) -> (&'static str, u32) {
    match st {
        QuestStatus::Locked => ("未解锁", COL_LOCKED),
        QuestStatus::Active => ("进行中", COL_CYAN),
        QuestStatus::Completed => ("已完成", COL_GREEN),
    }
}

pub(crate) fn draw_screen(
    host: &dyn ClientHost,
    raw_draw: &mut dyn DrawContext,
    mouse: [f32; 2],
    st: Option<&crate::state::PlayerQuestState>,
) {
    if let Ok(mut g) = CLIENT_STATUS_SNAPSHOT.lock() {
        *g = st.cloned();
    }

    let big = big_text_enabled(host);
    let s = if big { 1.14f32 } else { 1.0f32 };
    let mut sd = ScaleDraw { inner: raw_draw, s };
    let draw = &mut sd;
    let [sw, sh] = draw.size();
    let m = [mouse[0] / s, mouse[1] / s];

    // 全屏遮罩
    fill_r(draw, [0.0, 0.0, sw, sh], 0xB80A0E18);

    let pw = (sw - 20.0).clamp(260.0, 640.0).min(sw - 8.0);
    let ph = (sh - 20.0).clamp(200.0, 420.0).min(sh - 8.0);
    let px = (sw - pw) / 2.0;
    let py = (sh - ph) / 2.0;

    fill_r(draw, [px, py, pw, ph], COL_PANEL);
    border_r(draw, [px, py, pw, ph], COL_BORDER);
    fill_r(draw, [px, py, pw, 3.0], COL_ACCENT);

    // 默认状态（首帧或刚登录尚未同步到副本时）
    let default_st = crate::state::PlayerQuestState::default();
    let st_ref = st.unwrap_or(&default_st);

    let done_count = engine::quests().iter().enumerate().filter(|(i, _)| st_ref.is_done(*i)).count();
    let close_w = 58.0f32;
    let close_rect = [px + pw - close_w - 10.0, py + 9.0, close_w, 24.0];
    let close_hovered = hit(close_rect, m[0], m[1]);
    fill_r(draw, close_rect, if close_hovered { COL_ROW_HOVER } else { COL_BTN_RED });
    border_r(draw, close_rect, 0xFF8E4A5A);
    draw.text("关闭", [close_rect[0] + 19.0, close_rect[1] + 6.0], COL_TEXT, false);

    draw.text("任务核心 QuestCore", [px + 12.0, py + 11.0], COL_ACCENT, true);
    let sub_x = px + 128.0;
    let sub_max = (close_rect[0] - sub_x - 8.0).max(0.0);
    draw.text(
        &fit_text(draw, &format!("已完成 {done_count}/{} · 点任务行追踪", engine::quests().len()), sub_max),
        [sub_x, py + 13.0],
        COL_DIM,
        false,
    );

    // 回执横幅（固定槽位，避免布局抖动）
    let banner_y = py + 40.0;
    let banner_h = 24.0;
    let (banner_txt, banner_col, banner_bg) = match banner_now() {
        Some(b) => (b, COL_GREEN, 0xCC1B3528),
        None => {
            let tracked_title = st_ref
                .tracked_index()
                .and_then(|i| engine::quests().get(i))
                .map(|q| q.title)
                .unwrap_or("自动（第一个进行中任务）");
            (format!("当前追踪：{tracked_title}"), COL_CYAN, 0xCC182838)
        }
    };
    fill_r(draw, [px + 10.0, banner_y, pw - 20.0, banner_h], banner_bg);
    draw.text(
        &fit_text(draw, &banner_txt, pw - 32.0),
        [px + 18.0, banner_y + 6.0],
        banner_col,
        false,
    );

    // 底部按钮栏
    let foot_h = 36.0f32;
    let foot_y = py + ph - foot_h;
    let untrack_rect = [px + pw - 112.0, foot_y + 5.0, 102.0, 26.0];
    fill_r(draw, untrack_rect, if hit(untrack_rect, m[0], m[1]) { COL_ROW_HOVER } else { COL_BTN });
    border_r(draw, untrack_rect, COL_BORDER);
    draw.text("取消追踪", [untrack_rect[0] + 25.0, untrack_rect[1] + 7.0], COL_TEXT, false);
    draw.text(
        &fit_text(draw, "点任务行追踪 · 拖动或滚轮翻页 · Esc/K 关闭", untrack_rect[0] - px - 22.0),
        [px + 12.0, foot_y + 13.0],
        COL_DIM,
        false,
    );

    // 列表可视区
    let view_rect = [px + 10.0, banner_y + banner_h + 6.0, pw - 20.0, (foot_y - 6.0) - (banner_y + banner_h + 6.0)];
    let row_h = 64.0f32;
    let row_gap = 6.0f32;
    let total_h = if engine::quests().is_empty() {
        0.0
    } else {
        engine::quests().len() as f32 * row_h + (engine::quests().len() - 1) as f32 * row_gap
    };
    let max_scroll = (total_h - view_rect[3]).max(0.0);

    // 先更新滚动与几何缓存
    with_ui(|u| {
        if !u.was_open {
            u.scroll = 0.0;
            u.was_open = true;
        }
        u.scroll = u.scroll.clamp(0.0, max_scroll);
        u.max_scroll = max_scroll;
        u.scale = s;
        u.view_rect = view_rect;
        u.close_rect = close_rect;
        u.untrack_rect = untrack_rect;
        u.rows.clear();
    });

    let scroll = with_ui(|u| u.scroll);

    let _ = draw.with_scissor(view_rect, &mut |d| {
        let mut y = view_rect[1] - scroll;
        for (qi, q) in engine::quests().iter().enumerate() {
            let r = [view_rect[0], y, view_rect[2], row_h];
            y += row_h + row_gap;
            // 完全在裁剪区外的行不画，但仍登记（touch 坐标若在可视区外也不会命中）
            with_ui(|u| u.rows.push((qi, r)));
            if r[1] + r[3] < view_rect[1] || r[1] > view_rect[1] + view_rect[3] {
                continue;
            }
            draw_row(host, d, r, qi, q, st_ref, m);
        }
    });

    if engine::quests().is_empty() {
        draw.text("（任务表为空：请检查 data/questcore/quests/*.json）", [px + 20.0, view_rect[1] + 16.0], COL_DIM, false);
    } else if max_scroll > 0.5 {
        // 右侧滚动条
        let track_h = view_rect[3];
        let thumb_h = (track_h * (view_rect[3] / total_h)).clamp(18.0, track_h);
        let thumb_y = view_rect[1] + (track_h - thumb_h) * (scroll / max_scroll);
        fill_r(draw, [view_rect[0] + view_rect[2] - 2.0, view_rect[1], 2.0, track_h], 0x55000000);
        fill_r(draw, [view_rect[0] + view_rect[2] - 3.0, thumb_y, 3.0, thumb_h], COL_ACCENT);
    }
}

fn draw_row(
    host: &dyn ClientHost,
    d: &mut dyn DrawContext,
    r: [f32; 4],
    qi: usize,
    q: &QuestDef,
    st: &crate::state::PlayerQuestState,
    m: [f32; 2],
) {
    let status = engine::status_of(st, qi);
    let is_tracked = st.tracked_index() == Some(qi);
    let pressed = with_ui(|u| u.pressed_target == Some(Target::Row(qi)));
    let hovered = hit(r, m[0], m[1]) && m[1] >= r[1];

    let bg = if is_tracked {
        COL_ROW_TRACKED
    } else if pressed || hovered {
        COL_ROW_HOVER
    } else {
        COL_ROW
    };
    fill_r(d, r, bg);
    border_r(d, r, if is_tracked { COL_ACCENT } else { 0xFF313C52 });

    if is_tracked {
        fill_r(d, [r[0], r[1], 3.0, r[3]], COL_ACCENT);
    }

    let [x, y, w, _h] = r;
    // 图标（36x36 大点击视觉锚点）
    let icon_bg = [x + 8.0, y + 9.0, 32.0, 32.0];
    fill_r(d, icon_bg, 0xFF141A26);
    let mut icon_drawn = false;
    if let Some(ik) = item_key_of(host, q.icon) {
        icon_drawn = d.item(ik, [x + 11.0, y + 12.0], 26.0);
    }
    if !icon_drawn {
        d.text("?", [x + 20.0, y + 18.0], COL_DIM, false);
    }

    // 状态徽章（右侧）
    let (badge_txt, badge_col) = status_badge(status);
    let badge_w = d.text_width(badge_txt) + 14.0;
    let badge_rect = [x + w - badge_w - 10.0, y + 8.0, badge_w, 18.0];
    fill_r(d, badge_rect, 0x66000000);
    border_r(d, badge_rect, badge_col);
    d.text(badge_txt, [badge_rect[0] + 7.0, badge_rect[1] + 4.0], badge_col, false);

    let right_reserved = if is_tracked { badge_w + 66.0 } else { badge_w + 14.0 };
    let text_x = x + 48.0;
    let text_max_w = (w - 48.0 - right_reserved).max(60.0);

    if is_tracked {
        d.text("追踪中", [x + w - right_reserved + 6.0, y + 12.0], COL_ACCENT, true);
    }

    // 标题
    let title_col = match status {
        QuestStatus::Locked => COL_LOCKED,
        QuestStatus::Active => COL_TEXT,
        QuestStatus::Completed => COL_GREEN,
    };
    d.text(&fit_text(d, q.title, text_max_w), [text_x, y + 8.0], title_col, true);

    // 进度或前置提示
    let counts = engine::counts_or_zero(st, qi);
    let line2 = if status == QuestStatus::Locked {
        let reqs: Vec<&str> = q.requires.iter().map(|r| crate::quest::find_quest(engine::quests(), r).map(|i| engine::quests()[i].title).unwrap_or(r)).collect();
        format!("前置未满足：{}", reqs.join("、"))
    } else if status == QuestStatus::Completed {
        "✔ 已完成全部目标".to_string()
    } else {
        q.objectives
            .iter()
            .enumerate()
            .map(|(oi, _)| objective_line_text(q, &counts, oi))
            .collect::<Vec<_>>()
            .join("  ")
    };
    let line2_col = if status == QuestStatus::Locked { COL_LOCKED } else { COL_TEXT };
    d.text(&fit_text(d, &line2, text_max_w), [text_x, y + 25.0], line2_col, false);

    // 进度条 + 描述/奖励行
    let bar_w = (text_max_w * 0.42).min(150.0).max(40.0);
    let ratio = if status == QuestStatus::Completed {
        1.0
    } else if !q.objectives.is_empty() {
        let sum: f32 = q
            .objectives
            .iter()
            .enumerate()
            .map(|(oi, o)| {
                if o.count > 0 {
                    counts.get(oi).copied().unwrap_or(0).min(o.count) as f32 / o.count as f32
                } else {
                    1.0
                }
            })
            .sum();
        sum / q.objectives.len() as f32
    } else {
        0.0
    };
    fill_r(d, [text_x, y + 45.0, bar_w, 5.0], COL_BAR_BG);
    if ratio > 0.0 {
        let bar_col = match status {
            QuestStatus::Locked => COL_LOCKED,
            QuestStatus::Active => COL_CYAN,
            QuestStatus::Completed => COL_GREEN,
        };
        fill_r(d, [text_x, y + 45.0, bar_w * ratio, 5.0], bar_col);
    }

    let info_x = text_x + bar_w + 8.0;
    let info_w = (x + w - info_x - 10.0).max(0.0);
    let info = if status == QuestStatus::Locked {
        q.desc.to_string()
    } else {
        format!("{} · 奖励：{}", q.desc, reward_text(q))
    };
    let info_col = match q.objectives.first().map(|o| o.kind) {
        Some(ObjKind::Kill) if status != QuestStatus::Locked => COL_DIM,
        _ => COL_DIM,
    };
    d.text(&fit_text(d, &info, info_w), [info_x, y + 41.0], info_col, false);
}

// 供输入钩子读取当前缩放比例的辅助（若未来在输入层直接用像素坐标）
#[allow(dead_code)]
pub(crate) fn current_scale() -> f32 {
    with_ui(|u| u.scale)
}
