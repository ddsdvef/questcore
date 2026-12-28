//! 任务书界面（FTB Quests 风格：可折叠侧边栏 + 大主视图 + 上下文底部工具条 + 右侧详情抽屉）
//! 与右上角 HUD（展开 / 折叠）。
//!
//! 坐标约定（本轮修复的核心）：
//! - `DrawContext::size()`、所有 `DrawContext` 绘制坐标、`screen.mouse`、`host.cursor()`
//!   **全部都是逻辑 GUI 像素**（同一坐标系）。因此 HUD 的绘制矩形与 `HUD_TOGGLE_RECTS`
//!   直接用 GUI 像素写入，**不再乘第二次 `s`**（上一版把 GUI 尺寸当物理像素导致热区偏移/错位）。
//! - `ScaleDraw` 只用于 `big_text` 时把逻辑画布整体放大 `s`（`size()` 返回 `inner.size()/s`，
//!   `screen.mouse` 也除以 `s` 换算回逻辑坐标），HUD 绘制同样走它，绘制与命中共享同一坐标常量。
//! - 节点树 `UiState.tree: TreeView`：拖动只调用 `pan_by`（不改 zoom）；缩放只由 `+`/`-`/百分比按钮
//!   调用 `zoom_in/zoom_out/reset_zoom`；滚轮在树视图只平移绝不缩放（`ui_logic::wheel_action`）。

use std::sync::Mutex;

use mod_api::*;

use crate::engine::{self, QuestStatus};
use crate::names::name_zh;
use crate::quest::{branch_label, canon_id, category_label, find_quest, lane_of, QuestDef};
use crate::state::PlayerQuestState;
use crate::tree::layout_tree_in;
use crate::ui_logic::{
    collapsed_hud_rect, detail_layout, detail_width, ensure_rect_visible, expanded_hud_rect,
    rect_contains, screen_metrics, sidebar_toggle, topbar_rects, wheel_action, ScreenMetrics,
    TreeView, ViewMode, WheelAction, DETAIL_REQ_ROW_H, DRAG_THRESHOLD,
};
use crate::{big_text_enabled, banner_now, queue_cmd, request_close, show_banner, ui_state_snapshot};

// ============================================================================
// 颜色（0xAARRGGBB）
// ============================================================================

const COL_BACKDROP: u32 = 0xC00A0E18;
const COL_PANEL: u32 = 0xF4141A28;
const COL_TOPBAR: u32 = 0xFF1B2338;
const COL_BOTTOMBAR: u32 = 0xFF1B2338;
const COL_SIDEBAR: u32 = 0xFF161D2C;
const COL_SIDEBAR_SEL: u32 = 0xFF2A3752;
const COL_ROW: u32 = 0xFF20293D;
const COL_ROW_HOVER: u32 = 0xFF2B3550;
const COL_ROW_TRACKED: u32 = 0xFF273647;
const COL_BORDER: u32 = 0xFF3C4864;
const COL_ACCENT: u32 = 0xFFFFD166;
const COL_TEXT: u32 = 0xFFF2F4F8;
const COL_DIM: u32 = 0xFFAAB4C8;
const COL_LOCKED: u32 = 0xFF7E889C;
const COL_UNLOCKED: u32 = 0xFFFFC857;
const COL_GREEN: u32 = 0xFF6CE58B;
const COL_CYAN: u32 = 0xFF67D4FF;
const COL_BAR_BG: u32 = 0xFF101622;
const COL_BTN: u32 = 0xFF2C3E5E;
const COL_BTN_ACTIVE: u32 = 0xFF3D5A88;
const COL_BTN_RED: u32 = 0xFF5A2B36;
const COL_CANVAS: u32 = 0xFF121926;
const COL_DETAIL: u32 = 0xFC0F1726;
/// 详情抽屉标题块高度（最多 2 行标题 + 图标高度）。
const DETAIL_TITLE_BLOCK_H: f32 = 28.0;

fn status_color(s: QuestStatus) -> u32 {
    match s {
        QuestStatus::Locked => COL_LOCKED,
        QuestStatus::Unlocked => COL_UNLOCKED,
        QuestStatus::Active => COL_CYAN,
        QuestStatus::Completed => COL_GREEN,
    }
}

// ============================================================================
// ScaleDraw（逻辑画布与屏幕缩放：big_text 时整体放大，坐标全为 GUI 像素）
// ============================================================================

struct ScaleDraw<'a> {
    inner: &'a mut dyn DrawContext,
    s: f32,
}

impl<'a> DrawContext for ScaleDraw<'a> {
    fn size(&self) -> [f32; 2] {
        let [w, h] = self.inner.size();
        if self.s == 1.0 {
            [w, h]
        } else {
            [w / self.s, h / self.s]
        }
    }

    fn text_width(&self, text: &str) -> f32 {
        // 逻辑宽度：文本以 scale=s 绘制，GUI 宽 = raw*s，换算回逻辑坐标即 raw。
        self.inner.text_width(text)
    }

    fn text(&mut self, text: &str, at: [f32; 2], argb: u32, shadow: bool) {
        let s = self.s;
        self.inner.text_scaled(text, [at[0] * s, at[1] * s], s, argb, shadow);
    }

    fn text_scaled(&mut self, text: &str, at: [f32; 2], scale: f32, argb: u32, shadow: bool) {
        let s = self.s;
        self.inner
            .text_scaled(text, [at[0] * s, at[1] * s], scale * s, argb, shadow);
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
// 绘制辅助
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
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    draw.fill([x, y, w, 1.0], argb);
    draw.fill([x, y + h - 1.0, w, 1.0], argb);
    draw.fill([x, y, 1.0, h], argb);
    draw.fill([x + w - 1.0, y, 1.0, h], argb);
}

/// 四边闭合的粗边框（线宽 `t` ≥ 1；用于选中金边等需要视觉加粗的场合）。
fn border_thick_r(draw: &mut dyn DrawContext, r: [f32; 4], argb: u32, t: f32) {
    let [x, y, w, h] = r;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let t = t.max(1.0).min(w * 0.5).min(h * 0.5);
    draw.fill([x, y, w, t], argb);
    draw.fill([x, y + h - t, w, t], argb);
    draw.fill([x, y + t, t, h - t * 2.0], argb);
    draw.fill([x + w - t, y + t, t, h - t * 2.0], argb);
}

fn hit(r: [f32; 4], x: f32, y: f32) -> bool {
    r[2] > 0.0 && r[3] > 0.0 && x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3]
}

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

pub(crate) fn reward_text(q: &QuestDef) -> String {
    let mut parts: Vec<String> = Vec::new();
    for r in q.rewards {
        match r.kind {
            crate::quest::RewardKind::Item => {
                // 内置物品/实体中文名映射（未知 id 回退去命名空间短 id），如 “面包×4”
                parts.push(format!("{}×{}", name_zh(r.id), r.amount));
            }
            crate::quest::RewardKind::Xp => parts.push(format!("经验{}", r.amount)),
        }
    }
    if parts.is_empty() { "无".into() } else { parts.join("、") }
}

/// 分支颜色（连线 / 分支标签共用）。
fn branch_color(b: &str) -> u32 {
    match b {
        "main" => 0xFF67D4FF,
        "combat" => 0xFFFF8A6B,
        "explore" => 0xFF5FE0C8,
        "merge" => 0xFFC49CFF,
        _ => 0xFF8FA0BC,
    }
}

/// 某任务的分支标签（空 branch 的旧 JSON 返回空串）。
fn quest_branch_label(q: &QuestDef) -> &'static str {
    // branch_label 返回 &str，但 QuestDef.branch 是 &'static str，这里直接透传生命周期
    branch_label(q.branch)
}

/// 节点卡片/列表行的分支·分类后缀。
fn branch_meta_text(q: &QuestDef) -> String {
    let b = quest_branch_label(q);
    let cat = category_label(engine::category_of(q));
    let opt = if q.optional { "可选 · " } else { "" };
    if b.is_empty() {
        format!("{opt}{cat}")
    } else {
        format!("{opt}{b} · {cat}")
    }
}

/// 详情抽屉的状态·分类·分支一行。
fn detail_badge_text(q: &QuestDef, status: QuestStatus) -> String {
    let mut parts = vec![engine::status_label(status).to_string(), category_label(engine::category_of(q))];
    let b = quest_branch_label(q);
    if !b.is_empty() {
        parts.push(b.to_string());
    }
    if q.optional {
        parts.push("可选支线".to_string());
    }
    parts.join(" · ")
}

fn objective_line_text(q: &QuestDef, st: &PlayerQuestState, qi: usize, oi: usize) -> String {
    let Some(o) = q.objectives.get(oi) else { return String::new() };
    let label = if o.label.is_empty() { o.kind.verb_zh() } else { o.label };
    let c = st.current_of(qi, oi).min(o.count);
    format!("{}: {} {}/{}", o.kind.verb_zh(), label, c, o.count)
}

pub(crate) fn pri_text(priority: i32) -> String {
    if priority > 0 {
        format!("★{}", priority)
    } else if priority < 0 {
        format!("☆{}", priority)
    } else {
        String::new()
    }
}

/// 紧凑标题（用于折叠 HUD，如 "✦ 夜晚试炼 0/5" 或原题截断）。
fn compact_title(title: &str) -> String {
    if let Some(rest) = title.strip_prefix("第") {
        if let Some(idx) = rest.find('：') {
            let tail = &rest[idx + '：'.len_utf8()..];
            if !tail.is_empty() {
                return tail.to_string();
            }
        }
    }
    title.to_string()
}

fn primary_progress(q: &QuestDef, st: &PlayerQuestState, qi: usize) -> (u32, u32) {
    if let Some(first) = q.objectives.first() {
        (st.current_of(qi, 0).min(first.count), first.count)
    } else {
        (0, 1)
    }
}

fn quest_progress_ratio(q: &QuestDef, st: &PlayerQuestState, qi: usize, status: QuestStatus) -> f32 {
    if status == QuestStatus::Completed {
        return 1.0;
    }
    let n = q.objectives.len().max(1) as f32;
    q.objectives
        .iter()
        .enumerate()
        .map(|(oi, o)| {
            if o.count > 0 {
                st.current_of(qi, oi).min(o.count) as f32 / o.count as f32
            } else {
                1.0
            }
        })
        .sum::<f32>()
        / n
}

pub(crate) fn category_completion(quests: &[QuestDef], st: &PlayerQuestState, cat: Option<&str>) -> (usize, usize) {
    let mut done = 0usize;
    let mut total = 0usize;
    for (qi, q) in quests.iter().enumerate() {
        let in_cat = match cat {
            Some(c) if !c.is_empty() && c != "all" => engine::category_of(q) == c,
            _ => true,
        };
        if in_cat {
            total += 1;
            if st.is_done(qi) {
                done += 1;
            }
        }
    }
    (done, total)
}

/// 某分类在当前状态下的节点数（与 `layout_tree_in(...).nodes.len()` 一致，用于底栏统计与测试）。
pub(crate) fn category_node_count(cat: Option<&str>) -> usize {
    layout_tree_in(crate::quests_gen::QUESTS, cat).nodes.len()
}

// ============================================================================
// HUD：展开 / 折叠 + GUI 像素点击热区
// ============================================================================

/// 记录上一次绘制的 HUD 按钮 **GUI 像素**矩形（与 `host.cursor()` 同一坐标系）。
static HUD_TOGGLE_RECTS: Mutex<Vec<[f32; 4]>> = Mutex::new(Vec::new());

pub(crate) fn hud_hit_test(_host: &dyn ClientHost, cursor: [f32; 2]) -> bool {
    HUD_TOGGLE_RECTS
        .lock()
        .ok()
        .map(|v| v.iter().any(|r| rect_contains(*r, cursor[0], cursor[1])))
        .unwrap_or(false)
}

#[cfg(test)]
pub(crate) fn hud_toggle_rects() -> Vec<[f32; 4]> {
    HUD_TOGGLE_RECTS.lock().ok().map(|v| v.clone()).unwrap_or_default()
}

pub(crate) fn draw_hud(
    host: &dyn ClientHost,
    raw_draw: &mut dyn DrawContext,
    st: Option<&PlayerQuestState>,
    show_desc: bool,
    scale: f32,
    y_offset: f32,
) {
    let big = big_text_enabled(host);
    let collapsed = crate::hud_collapsed_setting(host);
    draw_hud_core(raw_draw, st, show_desc, scale, y_offset, big, collapsed);
}

/// HUD 绘制核心（不依赖 Host，可单测：绘制矩形与命中矩形共用同一套 GUI 像素坐标）。
pub(crate) fn draw_hud_core(
    raw_draw: &mut dyn DrawContext,
    st: Option<&PlayerQuestState>,
    show_desc: bool,
    scale: f32,
    y_offset: f32,
    big: bool,
    collapsed: bool,
) {
    if let Ok(mut r) = HUD_TOGGLE_RECTS.lock() {
        r.clear();
    }
    let Some(st) = st else { return };

    // 有效追踪任务：显式合法追踪 > 自动追踪（只从已解锁未完成任务中选）> None（不画）
    let Some(qi) = engine::tracked_quest_index(st) else {
        // 全部完成或没有任何已解锁任务时，HUD 不画（符合规则 4）。
        return;
    };
    let q = &crate::quests_gen::QUESTS[qi];

    let s = (scale.clamp(0.8, 2.0)) * if big { 1.1 } else { 1.0 };

    // `raw_draw.size()` 就是 GUI 像素（与 cursor 一致），全流程只用一套坐标。
    // 用 ScaleDraw 让所有绘制坐标是「缩放前逻辑像素」，由 ScaleDraw 统一乘一次 s 输出到 GUI 像素；
    // 写进热区的矩形也用同一比例换算（逻辑 * s），与绘制像素严格一致。
    let [sw_gui, sh_gui] = raw_draw.size();

    if collapsed {
        // 折叠态：紧凑单行 "✦ 夜晚试炼 0/5  [+]"，高约 18 逻辑像素（缩放后），半透明底。
        let (cur, target) = primary_progress(q, st, qi);
        let label = format!("✦ {} {}/{}", compact_title(q.title), cur, target);
        let btn_label = "[+]";
        // 预测量宽度（raw_draw.text_width 返回 GUI 像素 → 除以 s 得逻辑像素）
        let btn_w = (raw_draw.text_width(btn_label) + 10.0).max(20.0);
        let txt_w = raw_draw.text_width(&label).min(120.0);
        let rect = collapsed_hud_rect(sw_gui, sh_gui, s, txt_w, btn_w, y_offset);

        let mut sd = ScaleDraw { inner: raw_draw, s };
        let draw = &mut sd;
        let [px, py, pw, ph] = rect.map(|v| v / s);
        fill_r(draw, [px, py, pw, ph], 0xAA121824);
        fill_r(draw, [px, py, 2.0, ph], COL_ACCENT);

        let btn_rect = [px + 2.0, py + 1.0, btn_w, ph - 2.0];
        fill_r(draw, btn_rect, 0x772C3E5E);
        draw.text(btn_label, [btn_rect[0] + 3.0, py + 2.5], COL_ACCENT, false);

        let text_x = btn_rect[0] + btn_w + 4.0;
        let text_max = (px + pw - text_x - 3.0).max(16.0);
        draw.text(&fit_text(draw, &label, text_max), [text_x, py + 2.5], COL_TEXT, true);

        // 折叠态整块胶囊都可以点来展开（大热区），写入 GUI 像素矩形（与 cursor 一致）。
        if let Ok(mut r) = HUD_TOGGLE_RECTS.lock() {
            r.push(rect);
        }
        return;
    }

    // 展开态：标题 + 目标 + 描述，左上角独立折叠小按钮 [–]
    // 宽度测量：raw_draw.text_width 得到 GUI 像素，除以 s 换回逻辑像素
    let tw = |t: &str| raw_draw.text_width(t);
    let btn_w = 14.0f32;
    let btn_h = 12.0f32;
    let mut content_w = tw(q.title) + btn_w + 26.0;
    for (oi, o) in q.objectives.iter().enumerate() {
        let label = if o.label.is_empty() { o.kind.verb_zh() } else { o.label };
        let c = st.current_of(qi, oi).min(o.count);
        let line = format!("{}: {} {}/{}", o.kind.verb_zh(), label, c, o.count);
        content_w = content_w.max(tw(&line) + 16.0);
    }
    let desc_w_limit = 160.0f32.max(content_w);
    let desc_lines = if show_desc && !q.desc.is_empty() {
        // wrap_cn 需要 DrawContext.text_width（GUI 像素），构造临时换算：用 raw_draw 直接测量并除以 s
        wrap_cn(raw_draw, q.desc, desc_w_limit - 12.0, 2)
    } else {
        Vec::new()
    };
    for l in &desc_lines {
        content_w = content_w.max(tw(l) + 14.0);
    }

    let header_h = 14.0f32;
    let row_h = 10.5f32;
    let desc_h = desc_lines.len() as f32 * 9.5;
    let ph_l = (header_h + q.objectives.len() as f32 * row_h + desc_h + 7.0).max(26.0);
    let rect = expanded_hud_rect(sw_gui, sh_gui, s, content_w, ph_l, y_offset);

    let mut sd = ScaleDraw { inner: raw_draw, s };
    let draw = &mut sd;
    let [px, py, pw, ph] = rect.map(|v| v / s);

    fill_r(draw, [px, py, pw, ph], COL_BG_HUD);
    fill_r(draw, [px, py, 2.0, ph], COL_ACCENT);
    border_r(draw, [px, py, pw, ph], 0x50384458);

    // 折叠按钮：标题行最左侧，[–]
    let btn_rect = [px + 2.5, py + 1.5, btn_w, btn_h];
    fill_r(draw, btn_rect, 0x88304460);
    border_r(draw, btn_rect, 0x773C5A80);
    draw.text("–", [btn_rect[0] + 4.5, btn_rect[1] + 1.5], COL_ACCENT, false);

    let title_x = btn_rect[0] + btn_w + 4.0;
    let title = format!("◆ {}", q.title);
    draw.text(
        &fit_text(draw, &title, (px + pw - title_x - 3.0).max(20.0)),
        [title_x, py + 3.0],
        COL_ACCENT,
        true,
    );

    let mut cy = py + header_h + 1.0;
    let bottom_limit = py + ph - 1.5;
    for (oi, o) in q.objectives.iter().enumerate() {
        if cy + row_h > bottom_limit {
            break;
        }
        let c = st.current_of(qi, oi).min(o.count);
        let ratio = if o.count > 0 { c as f32 / o.count as f32 } else { 1.0 };
        let label = if o.label.is_empty() { o.kind.verb_zh() } else { o.label };
        let line = format!("{}: {} {}/{}", o.kind.verb_zh(), label, c, o.count);
        let col = if ratio >= 1.0 { COL_GREEN } else { COL_TEXT };
        draw.text(&fit_text(draw, &line, pw - 8.0), [px + 4.0, cy], col, true);
        let bw = pw - 8.0;
        fill_r(draw, [px + 4.0, cy + 8.2, bw, 1.4], COL_BAR_BG);
        if ratio > 0.0 {
            fill_r(
                draw,
                [px + 4.0, cy + 8.2, bw * ratio, 1.4],
                if ratio >= 1.0 { COL_GREEN } else { COL_CYAN },
            );
        }
        cy += row_h;
    }

    if show_desc && !desc_lines.is_empty() && cy + 8.0 <= bottom_limit {
        for l in &desc_lines {
            if cy + 8.5 > bottom_limit {
                break;
            }
            draw.text(&fit_text(draw, l, pw - 8.0), [px + 4.0, cy], COL_DIM, true);
            cy += 9.5;
        }
    }

    // 折叠按钮热区：逻辑矩形 * s = 与绘制完全一致的 GUI 像素矩形，再做 2px 外扩便于点中；
    // 最后夹回屏幕范围内（贴顶时外扩不越过屏幕边界）。
    let mut b = [btn_rect[0] * s - 2.0, btn_rect[1] * s - 2.0, btn_rect[2] * s + 4.0, btn_rect[3] * s + 4.0];
    if b[0] < 0.0 {
        b[2] += b[0];
        b[0] = 0.0;
    }
    if b[1] < 0.0 {
        b[3] += b[1];
        b[1] = 0.0;
    }
    if let Ok(mut r) = HUD_TOGGLE_RECTS.lock() {
        r.push(b);
    }
}

/// 展开态 HUD 背景色（半透明深蓝黑）。
const COL_BG_HUD: u32 = 0xD0101420;


// ============================================================================
// 任务书界面状态机
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Close,
    ViewList,
    ViewTree,
    SidebarToggle,
    /// None = 全部
    Cat(Option<String>),
    ListRow(usize),
    TreeNode(usize),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    /// 触屏水平平移兜底按钮（Android 触控手势只合成纵向滚动，收不到 dx）
    PanLeft,
    PanRight,
    CenterTracked,
    ResetView,
    DetailTrack,
    DetailClose,
    DetailReq(usize),
}

struct UiState {
    was_open: bool,
    view_mode: ViewMode,
    sidebar_collapsed: bool,
    /// 当前分类筛选：None = 全部
    selected_cat: Option<String>,
    list_scroll: f32,
    list_max_scroll: f32,
    sidebar_scroll: f32,
    sidebar_max_scroll: f32,
    /// 节点树缩放/平移（纯函数结构：拖动只改 pan，按钮只改 zoom）
    tree: TreeView,
    pan_inited_for_cat: Option<Option<String>>,
    selected_node: Option<usize>,
    highlight_req: Option<usize>,

    scale: f32,
    down_pos: Option<(f32, f32)>,
    down_target: Option<Target>,
    pressed_target: Option<Target>,
    moved: f32,
    dragging: bool,
    down_in_canvas: bool,
    down_in_list: bool,
    down_in_sidebar: bool,

    // 当前帧几何缓存（逻辑坐标）
    metrics: ScreenMetrics,
    close_rect: [f32; 4],
    view_list_rect: [f32; 4],
    view_tree_rect: [f32; 4],
    sidebar_toggle_rect: [f32; 4],
    /// (分类 key, 行矩形)
    sidebar_items: Vec<(Option<String>, [f32; 4])>,
    list_view_rect: [f32; 4],
    rows: Vec<(usize, [f32; 4])>,
    canvas_rect: [f32; 4],
    tool_zoom_in: [f32; 4],
    tool_zoom_out: [f32; 4],
    tool_pan_left: [f32; 4],
    tool_pan_right: [f32; 4],
    /// 当前布局内容世界尺寸 [w, h]（用于平移边界 clamp，按实际布局包围盒而非硬编码）
    tree_content: [f32; 2],
    tool_zoom_reset: [f32; 4],
    tool_center: [f32; 4],
    tool_reset: [f32; 4],
    tree_nodes: Vec<(usize, [f32; 4])>,
    detail_panel_rect: [f32; 4],
    detail_track_rect: [f32; 4],
    detail_close_rect: [f32; 4],
    detail_req_rows: Vec<(usize, [f32; 4])>,
    detail_open: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            was_open: false,
            view_mode: ViewMode::List,
            sidebar_collapsed: false,
            selected_cat: None,
            list_scroll: 0.0,
            list_max_scroll: 0.0,
            sidebar_scroll: 0.0,
            sidebar_max_scroll: 0.0,
            tree: TreeView::default(),
            pan_inited_for_cat: None,
            selected_node: None,
            highlight_req: None,
            scale: 1.0,
            down_pos: None,
            down_target: None,
            pressed_target: None,
            moved: 0.0,
            dragging: false,
            down_in_canvas: false,
            down_in_list: false,
            down_in_sidebar: false,
            metrics: screen_metrics(320.0, 240.0, false),
            close_rect: [0.0; 4],
            view_list_rect: [0.0; 4],
            view_tree_rect: [0.0; 4],
            sidebar_toggle_rect: [0.0; 4],
            sidebar_items: Vec::new(),
            list_view_rect: [0.0; 4],
            rows: Vec::new(),
            canvas_rect: [0.0; 4],
            tool_zoom_in: [0.0; 4],
            tool_zoom_out: [0.0; 4],
            tool_pan_left: [0.0; 4],
            tool_pan_right: [0.0; 4],
            tree_content: crate::ui_logic::DEFAULT_CONTENT,
            tool_zoom_reset: [0.0; 4],
            tool_center: [0.0; 4],
            tool_reset: [0.0; 4],
            tree_nodes: Vec::new(),
            detail_panel_rect: [0.0; 4],
            detail_track_rect: [0.0; 4],
            detail_close_rect: [0.0; 4],
            detail_req_rows: Vec::new(),
            detail_open: false,
        }
    }
}

static UI: Mutex<Option<UiState>> = Mutex::new(None);

fn with_ui<R>(f: impl FnOnce(&mut UiState) -> R) -> R {
    let mut guard = UI.lock().unwrap_or_else(|e| e.into_inner());
    let st = guard.get_or_insert_with(UiState::default);
    f(st)
}

#[cfg(test)]
pub(crate) fn reset_ui_for_test() {
    if let Ok(mut g) = UI.lock() {
        *g = Some(UiState::default());
    }
}

/// 侧栏折叠状态（供测试与纯逻辑校验）。
#[cfg(test)]
pub(crate) fn sidebar_collapsed_state() -> bool {
    with_ui(|u| u.sidebar_collapsed)
}

#[cfg(test)]
pub(crate) fn selected_cat_state() -> Option<String> {
    with_ui(|u| u.selected_cat.clone())
}

#[cfg(test)]
pub(crate) fn selected_node_state() -> Option<usize> {
    with_ui(|u| u.selected_node)
}

#[cfg(test)]
pub(crate) fn tree_state() -> TreeView {
    with_ui(|u| u.tree)
}

#[cfg(test)]
pub(crate) fn detail_open_state() -> bool {
    with_ui(|u| u.detail_open)
}

#[cfg(test)]
pub(crate) fn view_mode_state() -> ViewMode {
    with_ui(|u| u.view_mode)
}

/// 测试用：注入一帧几何（与 `draw_screen` 相同的布局计算），便于不依赖真实渲染也能驱动指针事件。
#[cfg(test)]
pub(crate) fn test_layout_frame(sw: f32, sh: f32, st: &PlayerQuestState) {
    with_ui(|u| {
        u.scale = 1.0;
        let m = screen_metrics(sw, sh, u.sidebar_collapsed);
        u.metrics = m;
        let tr = topbar_rects(m.topbar);
        u.close_rect = tr.close;
        u.view_tree_rect = tr.tree;
        u.view_list_rect = tr.list;
        u.sidebar_toggle_rect = [m.sidebar[0] + 2.0, m.sidebar[1] + 2.0, 22.0, 22.0];
        let quests = crate::quests_gen::QUESTS;
        let cats = engine::categories();
        let mut items: Vec<(Option<String>, [f32; 4])> = Vec::new();
        let mut y = m.sidebar[1] + 27.0 - u.sidebar_scroll;
        let item_h = 22.0f32;
        items.push((None, [m.sidebar[0] + 2.0, y, m.sidebar[2] - 4.0, item_h]));
        y += item_h + 2.0;
        for c in &cats {
            items.push((Some(c.clone()), [m.sidebar[0] + 2.0, y, m.sidebar[2] - 4.0, item_h]));
            y += item_h + 2.0;
        }
        u.sidebar_items = items;
        u.sidebar_max_scroll = ((y + u.sidebar_scroll) - (m.sidebar[1] + m.sidebar[3])).max(0.0);
        match u.view_mode {
            ViewMode::List => {
                u.list_view_rect = m.main;
                let order = engine::list_order_for_category(st, u.selected_cat.as_deref());
                let row_h = 52.0f32;
                let gap = 5.0f32;
                let mut y = m.main[1] - u.list_scroll;
                let mut rows = Vec::new();
                for qi in order {
                    rows.push((qi, [m.main[0] + 4.0, y, m.main[2] - 8.0, row_h]));
                    y += row_h + gap;
                }
                u.list_max_scroll = (rows.last().map(|(_, r)| r[1] + r[3]).unwrap_or(m.main[1]) - m.main[1] - m.main[3]).max(0.0);
                u.rows = rows;
                u.canvas_rect = [0.0; 4];
                u.tree_nodes.clear();
                u.detail_open = u.selected_node.is_some();
            }
            ViewMode::Tree => {
                let bottom_h = crate::ui_logic::BOTTOMBAR_H;
                u.canvas_rect = m.main;
                let layout = layout_tree_in(quests, u.selected_cat.as_deref()).with_status(st);
                u.tree_content = layout.content_size();
                let origin = [m.main[0], m.main[1]];
                let mut nodes = Vec::new();
                for n in &layout.nodes {
                    let sx = origin[0] + u.tree.pan.0 + n.x * u.tree.zoom;
                    let sy = origin[1] + u.tree.pan.1 + n.y * u.tree.zoom;
                    nodes.push((n.qi, [sx, sy, n.w * u.tree.zoom, n.h * u.tree.zoom]));
                }
                u.tree_nodes = nodes;
                u.rows.clear();
                // 与 draw_tree_view 一致：选中节点才打开详情抽屉
                u.detail_open = u.selected_node.is_some();
                // 底栏工具按钮（与 draw_screen 保持一致）
                let b = m.bottombar;
                u.tool_zoom_out = [b[0] + 4.0, b[1] + 2.0, 22.0, bottom_h - 4.0];
                u.tool_zoom_reset = [b[0] + 28.0, b[1] + 2.0, 42.0, bottom_h - 4.0];
                u.tool_zoom_in = [b[0] + 72.0, b[1] + 2.0, 22.0, bottom_h - 4.0];
                u.tool_center = [b[0] + 98.0, b[1] + 2.0, 52.0, bottom_h - 4.0];
                u.tool_reset = [b[0] + 154.0, b[1] + 2.0, 58.0, bottom_h - 4.0];
                u.tool_pan_left = [b[0] + 216.0, b[1] + 2.0, 22.0, bottom_h - 4.0];
                u.tool_pan_right = [b[0] + 241.0, b[1] + 2.0, 22.0, bottom_h - 4.0];
            }
        }
    });
}

fn find_target_in(u: &UiState, lx: f32, ly: f32) -> Option<Target> {
    if hit(u.close_rect, lx, ly) {
        return Some(Target::Close);
    }
    if hit(u.view_list_rect, lx, ly) {
        return Some(Target::ViewList);
    }
    if hit(u.view_tree_rect, lx, ly) {
        return Some(Target::ViewTree);
    }
    if hit(u.sidebar_toggle_rect, lx, ly) {
        return Some(Target::SidebarToggle);
    }
    // 侧栏（折叠时只保留窄条，整条可点也触发展开；这里只匹配可见项）
    if hit(u.metrics.sidebar, lx, ly) {
        if u.sidebar_collapsed {
            return Some(Target::SidebarToggle);
        }
        for (key, r) in &u.sidebar_items {
            if hit(*r, lx, ly) {
                return Some(Target::Cat(key.clone()));
            }
        }
        return None;
    }

    // 底栏工具（树视图）
    if u.view_mode == ViewMode::Tree {
        if hit(u.tool_zoom_in, lx, ly) {
            return Some(Target::ZoomIn);
        }
        if hit(u.tool_zoom_out, lx, ly) {
            return Some(Target::ZoomOut);
        }
        if hit(u.tool_zoom_reset, lx, ly) {
            return Some(Target::ZoomReset);
        }
        if hit(u.tool_center, lx, ly) {
            return Some(Target::CenterTracked);
        }
        if hit(u.tool_reset, lx, ly) {
            return Some(Target::ResetView);
        }
        if hit(u.tool_pan_left, lx, ly) {
            return Some(Target::PanLeft);
        }
        if hit(u.tool_pan_right, lx, ly) {
            return Some(Target::PanRight);
        }
    }

    // 详情抽屉优先于画布节点
    if u.detail_open && hit(u.detail_panel_rect, lx, ly) {
        if hit(u.detail_track_rect, lx, ly) {
            return Some(Target::DetailTrack);
        }
        if hit(u.detail_close_rect, lx, ly) {
            return Some(Target::DetailClose);
        }
        for (rqi, r) in &u.detail_req_rows {
            if hit(*r, lx, ly) {
                return Some(Target::DetailReq(*rqi));
            }
        }
        return None;
    }

    // 主内容区
    if u.view_mode == ViewMode::List {
        if hit(u.list_view_rect, lx, ly) {
            for (qi, r) in &u.rows {
                if hit(*r, lx, ly) {
                    return Some(Target::ListRow(*qi));
                }
            }
        }
        return None;
    }

    // Tree 视图：画布内点节点或空白
    if hit(u.canvas_rect, lx, ly) {
        for (qi, r) in u.tree_nodes.iter().rev() {
            if hit(*r, lx, ly) {
                return Some(Target::TreeNode(*qi));
            }
        }
        return None; // 空白画布拖动平移 / 点击关闭详情
    }
    None
}

pub(crate) fn pointer_down(x: f32, y: f32) {
    with_ui(|u| {
        let s = u.scale.max(0.01);
        let lx = x / s;
        let ly = y / s;
        let t = find_target_in(u, lx, ly);
        u.down_in_canvas = u.view_mode == ViewMode::Tree && hit(u.canvas_rect, lx, ly);
        u.down_in_list = u.view_mode == ViewMode::List && hit(u.list_view_rect, lx, ly);
        u.down_in_sidebar = !u.sidebar_collapsed && hit(u.metrics.sidebar, lx, ly);

        u.down_pos = Some((lx, ly));
        u.down_target = t.clone();
        u.pressed_target = t;
        u.moved = 0.0;
        u.dragging = false;
    });
}

pub(crate) fn pointer_drag(dx: f32, dy: f32) {
    with_ui(|u| {
        if u.down_pos.is_none() {
            return;
        }
        let s = u.scale.max(0.01);
        let ldx = dx / s;
        let ldy = dy / s;
        u.moved += (ldx * ldx + ldy * ldy).sqrt();
        if u.moved > DRAG_THRESHOLD {
            u.dragging = true;
            u.pressed_target = None;
        }
        if u.dragging {
            if u.down_in_canvas {
                // ★ 单指拖动只平移，绝不改缩放；dx/dy 同时写入 pan.x / pan.y，按内容尺寸 clamp。
                let canvas = u.canvas_rect;
                let content = u.tree_content;
                u.tree.apply_pan(ldx, ldy, canvas, content);
            } else if u.down_in_list {
                u.list_scroll = (u.list_scroll - ldy).clamp(0.0, u.list_max_scroll.max(0.0));
            } else if u.down_in_sidebar {
                u.sidebar_scroll = (u.sidebar_scroll - ldy).clamp(0.0, u.sidebar_max_scroll.max(0.0));
            }
        }
    });
}

pub(crate) fn pointer_up(x: f32, y: f32) {
    let action = with_ui(|u| {
        let s = u.scale.max(0.01);
        let lx = x / s;
        let ly = y / s;
        let down_t = u.down_target.take();
        let moved = u.moved;
        let dragging = u.dragging;
        // 注意：必须在 `take()` 之前判定，否则任何画布点击都会被误判为“点空白”。
        let empty_canvas_tap = u.down_in_canvas && down_t.is_none();
        u.down_pos = None;
        u.pressed_target = None;
        u.dragging = false;
        u.moved = 0.0;
        u.down_in_canvas = false;
        u.down_in_list = false;
        u.down_in_sidebar = false;

        if dragging || moved >= DRAG_THRESHOLD + 3.0 {
            return None;
        }
        if empty_canvas_tap {
            // 点画布空白：关闭详情（统一由后面的 None 分支处理）
            return None;
        }
        let Some(t) = down_t else { return None };
        // 松手点必须仍在目标上
        if let Some(rt) = target_rect_of(u, &t) {
            if !hit(rt, lx, ly) {
                return None;
            }
            if matches!(t, Target::ListRow(_)) && !hit(u.list_view_rect, lx, ly) {
                return None;
            }
            if matches!(t, Target::TreeNode(_)) && !hit(u.canvas_rect, lx, ly) {
                return None;
            }
        }
        Some(t)
    });

    match action {
        Some(Target::Close) => request_close(),
        Some(Target::ViewList) => {
            with_ui(|u| {
                u.view_mode = ViewMode::List;
                u.list_scroll = 0.0;
                // 切换视图时清掉选中，详情抽屉只在点击节点/行时出现
                u.selected_node = None;
                u.highlight_req = None;
                u.detail_open = false;
            });
        }
        Some(Target::ViewTree) => {
            with_ui(|u| {
                u.view_mode = ViewMode::Tree;
                u.selected_node = None;
                u.highlight_req = None;
                u.detail_open = false;
            });
            center_tree_on_tracked_or_first(false);
        }
        Some(Target::SidebarToggle) => {
            with_ui(|u| {
                u.sidebar_collapsed = sidebar_toggle(u.sidebar_collapsed);
            });
        }
        Some(Target::Cat(key)) => {
            with_ui(|u| {
                u.selected_cat = key.clone();
                u.list_scroll = 0.0;
                u.highlight_req = None;
                // 若当前选中的详情节点不在该分类下，关闭详情抽屉
                if let Some(sel) = u.selected_node {
                    let in_cat = crate::quests_gen::QUESTS
                        .get(sel)
                        .map(|q| match &key {
                            Some(c) => engine::category_of(q) == c.as_str(),
                            None => true,
                        })
                        .unwrap_or(false);
                    if !in_cat {
                        u.selected_node = None;
                        u.detail_open = false;
                    }
                }
            });
            if with_ui(|u| u.view_mode == ViewMode::Tree) {
                center_tree_on_tracked_or_first(true);
            }
        }
        Some(Target::ListRow(qi)) => {
            with_ui(|u| {
                u.selected_node = Some(qi);
                u.detail_open = true;
            });
            act_on_quest_click(qi);
        }
        Some(Target::TreeNode(qi)) => {
            with_ui(|u| {
                u.selected_node = Some(qi);
                u.highlight_req = None;
                u.detail_open = true;
            });
            ensure_selected_node_visible(qi);
        }
        Some(Target::PanLeft) => {
            with_ui(|u| {
                let canvas = u.canvas_rect;
                let step = TreeView::pan_step(canvas);
                let content = u.tree_content;
                u.tree.apply_pan(step[0], 0.0, canvas, content);
            });
        }
        Some(Target::PanRight) => {
            with_ui(|u| {
                let canvas = u.canvas_rect;
                let step = TreeView::pan_step(canvas);
                let content = u.tree_content;
                u.tree.apply_pan(-step[0], 0.0, canvas, content);
            });
        }
        Some(Target::ZoomIn) => {
            with_ui(|u| u.tree.zoom_in());
        }
        Some(Target::ZoomOut) => {
            with_ui(|u| u.tree.zoom_out());
        }
        Some(Target::ZoomReset) => {
            // 点击百分比按钮：仅重置缩放，不移动 pan
            with_ui(|u| u.tree.reset_zoom());
        }
        Some(Target::CenterTracked) => {
            let sel = with_ui(|u| u.selected_node.filter(|&i| i < crate::quests_gen::QUESTS.len()));
            match sel {
                Some(qi) => center_tree_on_node(qi),
                None => center_tree_on_tracked_or_first(true),
            }
            show_banner("已居中选中/当前追踪节点");
        }
        Some(Target::ResetView) => {
            with_ui(|u| {
                u.tree.reset();
                u.highlight_req = None;
            });
            center_tree_on_tracked_or_first(true);
        }
        Some(Target::DetailTrack) => {
            let sel = with_ui(|u| u.selected_node);
            if let Some(qi) = sel {
                act_on_quest_click(qi);
            }
        }
        Some(Target::DetailClose) => {
            with_ui(|u| {
                u.selected_node = None;
                u.highlight_req = None;
                u.detail_open = false;
            });
        }
        Some(Target::DetailReq(rqi)) => {
            // 点击前置项：切到该前置所属分类并居中高亮；若不在当前分类则同时切换筛选
            let quests = crate::quests_gen::QUESTS;
            let Some(rq) = quests.get(rqi) else { return };
            let cur_cat = with_ui(|u| u.selected_cat.clone());
            let in_cat = match &cur_cat {
                Some(c) => engine::category_of(rq) == c.as_str(),
                None => true,
            };
            if !in_cat {
                let cat = engine::category_of(rq).to_string();
                with_ui(|u| {
                    u.selected_cat = Some(cat);
                    u.selected_node = Some(rqi);
                    u.highlight_req = Some(rqi);
                });
            } else {
                with_ui(|u| {
                    u.selected_node = Some(rqi);
                    u.highlight_req = Some(rqi);
                });
            }
            center_tree_on_node(rqi);
            show_banner(format!("前置：{}（点击可查看/追踪）", rq.title));
        }
        None => {
            // 点画布空白处：关闭详情抽屉
            with_ui(|u| {
                if u.detail_open {
                    u.selected_node = None;
                    u.highlight_req = None;
                    u.detail_open = false;
                }
            });
        }
    }
}

fn target_rect_of(u: &UiState, t: &Target) -> Option<[f32; 4]> {
    match t {
        Target::Close => Some(u.close_rect),
        Target::ViewList => Some(u.view_list_rect),
        Target::ViewTree => Some(u.view_tree_rect),
        Target::SidebarToggle => Some(u.sidebar_toggle_rect),
        Target::Cat(key) => u.sidebar_items.iter().find(|(k, _)| k == key).map(|(_, r)| *r),
        Target::ListRow(qi) => u.rows.iter().find(|(q, _)| q == qi).map(|(_, r)| *r),
        Target::TreeNode(qi) => u.tree_nodes.iter().find(|(q, _)| q == qi).map(|(_, r)| *r),
        Target::ZoomIn => Some(u.tool_zoom_in),
        Target::ZoomOut => Some(u.tool_zoom_out),
        Target::PanLeft => Some(u.tool_pan_left),
        Target::PanRight => Some(u.tool_pan_right),
        Target::ZoomReset => Some(u.tool_zoom_reset),
        Target::CenterTracked => Some(u.tool_center),
        Target::ResetView => Some(u.tool_reset),
        Target::DetailTrack => Some(u.detail_track_rect),
        Target::DetailClose => Some(u.detail_close_rect),
        Target::DetailReq(rqi) => u.detail_req_rows.iter().find(|(q, _)| q == rqi).map(|(_, r)| *r),
    }
}

pub(crate) fn scroll_by(dx: f32, dy: f32, mouse: [f32; 2]) {
    with_ui(|u| {
        let s = u.scale.max(0.01);
        let lx = mouse[0] / s;
        let ly = mouse[1] / s;
        let act = wheel_action(
            u.view_mode,
            u.dragging,
            hit(u.list_view_rect, lx, ly),
            hit(u.canvas_rect, lx, ly),
            hit(u.metrics.sidebar, lx, ly),
        );
        match act {
            WheelAction::None => {}
            WheelAction::ScrollList => {
                u.list_scroll = (u.list_scroll + dy / s).clamp(0.0, u.list_max_scroll.max(0.0));
            }
            WheelAction::PanTree => {
                // ★ 滚轮在节点树只平移，绝不缩放（触屏手势在部分路径会被合成为滚轮）。
                // dx/dy 同时生效：触屏手势只给纵向 scroll[1] 时 dx=0 不影响，鼠标/触控板横向滚动也能平移。
                let canvas = u.canvas_rect;
                let content = u.tree_content;
                u.tree.apply_pan(dx / s, dy / s, canvas, content);
            }
            WheelAction::ScrollSidebar => {
                u.sidebar_scroll = (u.sidebar_scroll + dy / s).clamp(0.0, u.sidebar_max_scroll.max(0.0));
            }
        }
    });
}

fn center_tree_on_node(qi: usize) {
    let cat = with_ui(|u| u.selected_cat.clone());
    let quests = crate::quests_gen::QUESTS;
    let layout = layout_tree_in(quests, cat.as_deref());
    let Some(g) = layout.node(qi) else { return };
    with_ui(|u| {
        let [_, _, cw, ch] = u.canvas_rect;
        // 若详情抽屉开着，把节点放在画布左侧剩余区域的中心
        let dw = if u.detail_open { detail_width(cw) + 6.0 } else { 0.0 };
        let avail_w = (cw - dw).max(100.0);
        let cx = g.x + g.w * 0.5;
        let cy = g.y + g.h * 0.5;
        u.tree.pan.0 = avail_w * 0.5 - cx * u.tree.zoom;
        u.tree.pan.1 = ch * 0.5 - cy * u.tree.zoom;
        let canvas = u.canvas_rect;
        let content = layout.content_size();
        u.tree.clamp_pan_with(canvas, content);
        u.highlight_req = Some(qi);
    });
}

/// 选中节点后：若节点被右侧详情抽屉遮住或超出画布，自动平移回可见区（纯几何函数保证不遮）。
fn ensure_selected_node_visible(qi: usize) {
    with_ui(|u| {
        let canvas = u.canvas_rect;
        if canvas[2] <= 1.0 || canvas[3] <= 1.0 {
            return;
        }
        let cat = u.selected_cat.clone();
        let layout = layout_tree_in(crate::quests_gen::QUESTS, cat.as_deref());
        let Some(g) = layout.node(qi) else { return };
        let content = layout.content_size();
        let r = [
            canvas[0] + u.tree.pan.0 + g.x * u.tree.zoom,
            canvas[1] + u.tree.pan.1 + g.y * u.tree.zoom,
            g.w * u.tree.zoom,
            g.h * u.tree.zoom,
        ];
        let dw = detail_width(canvas[2]) + 4.0;
        let view = [canvas[0], canvas[1], (canvas[2] - dw).max(60.0), canvas[3]];
        let (dx, dy) = ensure_rect_visible(r, view, 4.0);
        if dx.abs() > 0.01 || dy.abs() > 0.01 {
            u.tree.apply_pan(dx, dy, canvas, content);
        }
    });
}

fn center_tree_on_tracked_or_first(force: bool) {
    with_ui(|u| {
        if !force && u.pan_inited_for_cat == Some(u.selected_cat.clone()) {
            return;
        }
        u.pan_inited_for_cat = Some(u.selected_cat.clone());
    });
    let target_qi = ui_state_snapshot()
        .and_then(|st| engine::tracked_quest_index(&st))
        .or_else(|| {
            let cat = with_ui(|u| u.selected_cat.clone());
            crate::quests_gen::QUESTS
                .iter()
                .position(|q| match &cat {
                    Some(c) => engine::category_of(q) == c.as_str(),
                    None => true,
                })
        });
    match target_qi {
        Some(qi) => {
            let cat = with_ui(|u| u.selected_cat.clone());
            let in_cat = crate::quests_gen::QUESTS
                .get(qi)
                .map(|q| match &cat {
                    Some(c) => engine::category_of(q) == c.as_str(),
                    None => true,
                })
                .unwrap_or(false);
            if in_cat {
                center_tree_on_node(qi);
            } else {
                let layout = layout_tree_in(crate::quests_gen::QUESTS, cat.as_deref());
                if let Some(first) = layout.nodes.first() {
                    center_tree_on_node(first.qi);
                } else {
                    with_ui(|u| u.tree.pan = (0.0, 0.0));
                }
            }
        }
        None => with_ui(|u| u.tree.pan = (0.0, 0.0)),
    }
}

fn act_on_quest_click(qi: usize) {
    let quests = crate::quests_gen::QUESTS;
    let Some(q) = quests.get(qi) else { return };
    let st = ui_state_snapshot().unwrap_or_default();
    match engine::status_of(&st, qi) {
        QuestStatus::Completed => {
            show_banner(format!("「{}」已完成", q.title));
        }
        QuestStatus::Locked => {
            let missing: Vec<String> = q
                .requires
                .iter()
                .filter_map(|r| match find_quest(quests, r) {
                    Some(i) if st.is_done(i) => None,
                    Some(i) => Some(format!(
                        "{}（{}）",
                        quests[i].title,
                        category_label(engine::category_of(&quests[i]))
                    )),
                    None => Some(canon_id(r)),
                })
                .collect();
            let first_missing_qi = q.requires.iter().find_map(|r| {
                let i = find_quest(quests, r)?;
                if st.is_done(i) { None } else { Some(i) }
            });
            let in_tree = with_ui(|u| {
                u.highlight_req = first_missing_qi;
                u.view_mode == ViewMode::Tree
            });
            // 节点树视图下把缺失前置居中并用金框高亮（跨分类则切到前置所在分类）
            if in_tree {
                if let Some(rqi) = first_missing_qi {
                    let cat = with_ui(|u| u.selected_cat.clone());
                    let cross = cat
                        .as_deref()
                        .map(|c| engine::category_of(&quests[rqi]) != c)
                        .unwrap_or(false);
                    if cross {
                        with_ui(|u| u.selected_cat = Some(engine::category_of(&quests[rqi]).to_string()));
                    }
                    center_tree_on_node(rqi);
                }
            }
            show_banner(format!("未解锁，缺前置：{}", missing.join("、")));
        }
        QuestStatus::Unlocked | QuestStatus::Active => {
            queue_cmd(format!("/questcore track {}", canon_id(q.id)));
            show_banner(format!("已请求追踪：{}", q.title));
        }
    }
}

// ============================================================================
// 任务书界面绘制
// ============================================================================

pub(crate) fn status_badge_text(st: QuestStatus, explicit_tracked: bool) -> (&'static str, u32) {
    match st {
        QuestStatus::Locked => ("未解锁", COL_LOCKED),
        QuestStatus::Unlocked => ("已解锁", COL_UNLOCKED),
        QuestStatus::Active => {
            if explicit_tracked { ("追踪中", COL_CYAN) } else { ("进行中", COL_CYAN) }
        }
        QuestStatus::Completed => ("已完成", COL_GREEN),
    }
}

pub(crate) fn draw_screen(
    host: &dyn ClientHost,
    raw_draw: &mut dyn DrawContext,
    mouse: [f32; 2],
    st: Option<&PlayerQuestState>,
) {
    let big = big_text_enabled(host);
    let s = if big { 1.12f32 } else { 1.0f32 };
    let mut sd = ScaleDraw { inner: raw_draw, s };
    let draw = &mut sd;
    let [sw, sh] = draw.size();
    let m = [mouse[0] / s, mouse[1] / s];

    fill_r(draw, [0.0, 0.0, sw, sh], COL_BACKDROP);

    // 若调用方暂时没给 st，尝试再读一次共享缓存（绝不回退到伪造的 default 覆盖真实缓存）
    let fallback;
    let mut syncing = false;
    let st_ref: &PlayerQuestState = match st {
        Some(v) => v,
        None => {
            fallback = ui_state_snapshot().unwrap_or_default();
            syncing = st.is_none();
            &fallback
        }
    };

    let (sidebar_collapsed, view_mode, sel_cat) = with_ui(|u| {
        u.scale = s;
        (u.sidebar_collapsed, u.view_mode, u.selected_cat.clone())
    });
    let mtr = screen_metrics(sw, sh, sidebar_collapsed);
    let quests = crate::quests_gen::QUESTS;

    // 面板底板
    fill_r(draw, mtr.panel, COL_PANEL);
    border_r(draw, mtr.panel, COL_BORDER);
    fill_r(draw, [mtr.panel[0], mtr.panel[1], mtr.panel[2], 2.0], COL_ACCENT);

    // ---- 顶部极简栏（高 26）----
    let tb = mtr.topbar;
    fill_r(draw, tb, COL_TOPBAR);
    fill_r(draw, [tb[0], tb[1] + tb[3] - 1.0, tb[2], 1.0], COL_BORDER);

    // 右侧 [列表] [节点树] [关闭]：整体内缩 `TOUCH_BACK_INSET`，避开 Android 触控 HUD 右上角 Back 按钮
    let tr = topbar_rects(tb);
    let close_rect = tr.close;
    let view_tree_rect = tr.tree;
    let view_list_rect = tr.list;
    let is_tree = view_mode == ViewMode::Tree;
    draw_btn(draw, view_list_rect, "列表", hit(view_list_rect, m[0], m[1]), !is_tree, COL_BTN);
    draw_btn(draw, view_tree_rect, "节点树", hit(view_tree_rect, m[0], m[1]), is_tree, COL_BTN);
    draw_btn(draw, close_rect, "关闭", hit(close_rect, m[0], m[1]), false, COL_BTN_RED);

    // 左侧：任务核心 · 当前分类名 进度
    let cat_key: Option<String> = sel_cat.clone();
    let cat_name = match &cat_key {
        None => "全部".to_string(),
        Some(c) => category_label(c),
    };
    let (cdone, ctotal) = category_completion(quests, st_ref, cat_key.as_deref());
    let left_txt = format!("✦ 任务核心 · {cat_name} {cdone}/{ctotal}");
    let left_max = (view_list_rect[0] - tb[0] - 12.0).max(40.0);
    draw.text(&fit_text(draw, &left_txt, left_max), [tb[0] + 6.0, tb[1] + 6.0], COL_ACCENT, true);

    // 提示（极简栏中部右侧的小提示，追踪任务用底栏显示，不再占整行横幅）
    // ---- 底部状态/工具条（高 24，上下文相关）----
    let bb = mtr.bottombar;
    fill_r(draw, bb, COL_BOTTOMBAR);
    fill_r(draw, [bb[0], bb[1], bb[2], 1.0], COL_BORDER);

    // ---- 侧边栏（可折叠分类栏）----
    let sb = mtr.sidebar;
    fill_r(draw, sb, COL_SIDEBAR);
    fill_r(draw, [sb[0] + sb[2] - 1.0, sb[1], 1.0, sb[3]], COL_BORDER);
    let sb_toggle = [sb[0] + 2.0, sb[1] + 2.0, 22.0, 22.0];
    draw_btn(draw, sb_toggle, if sidebar_collapsed { "▶" } else { "◀" }, hit(sb_toggle, m[0], m[1]), false, COL_BTN);

    let mut sidebar_items: Vec<(Option<String>, [f32; 4])> = Vec::new();
    if sidebar_collapsed {
        // 折叠成 30px 窄条：展开箭头 + 每个分类的首字
        let label_y = sb[1] + 28.0;
        draw.text("全", [sb[0] + 8.0, label_y], if cat_key.is_none() { COL_ACCENT } else { COL_DIM }, false);
        let cats = engine::categories();
        let mut y = label_y + 14.0;
        for c in &cats {
            if y + 14.0 > sb[1] + sb[3] {
                break;
            }
            let ch = category_label(c).chars().next().unwrap_or('?').to_string();
            let col = if cat_key.as_deref() == Some(c.as_str()) { COL_ACCENT } else { COL_DIM };
            draw.text(&ch, [sb[0] + 8.0, y], col, false);
            y += 14.0;
        }
    } else {
        let sidebar_scroll = with_ui(|u| u.sidebar_scroll);
        let cats = engine::categories();
        let item_h = 22.0f32;
        let item_gap = 2.0f32;
        let view_top = sb[1] + 27.0;
        let view_h = (sb[3] - 28.0).max(10.0);
        let total_h = (cats.len() as f32 + 1.0) * (item_h + item_gap);
        let max_scroll = (total_h - view_h).max(0.0);
        let sidebar_scroll_clamped = sidebar_scroll.clamp(0.0, max_scroll);

        let _ = draw.with_scissor([sb[0], view_top, sb[2], view_h], &mut |d| {
            let mut y = view_top - sidebar_scroll_clamped;
            // 全部
            let r_all = [sb[0] + 2.0, y, sb[2] - 4.0, item_h];
            sidebar_items.push((None, r_all));
            draw_sidebar_item(d, r_all, "全部", cdone, ctotal, cat_key.is_none(), hit(r_all, m[0], m[1]), quests, st_ref, None);
            y += item_h + item_gap;
            for c in &cats {
                let r = [sb[0] + 2.0, y, sb[2] - 4.0, item_h];
                sidebar_items.push((Some(c.clone()), r));
                let (dn, tt) = category_completion(quests, st_ref, Some(c.as_str()));
                let label = category_label(c);
                draw_sidebar_item(d, r, &label, dn, tt, cat_key.as_deref() == Some(c.as_str()), hit(r, m[0], m[1]), quests, st_ref, Some(c.as_str()));
                y += item_h + item_gap;
            }
        });
        // 侧栏滚动条
        if max_scroll > 0.5 {
            let track_h = view_h;
            let thumb_h = (track_h * (track_h / total_h)).clamp(14.0, track_h);
            let ty = view_top + (track_h - thumb_h) * (sidebar_scroll_clamped / max_scroll);
            fill_r(draw, [sb[0] + sb[2] - 3.0, ty, 2.0, thumb_h], COL_ACCENT);
        }
        with_ui(|u| {
            u.sidebar_max_scroll = max_scroll;
            u.sidebar_scroll = sidebar_scroll_clamped;
        });
    }

    // 写回本帧几何缓存
    with_ui(|u| {
        if !u.was_open {
            u.was_open = true;
        }
        u.metrics = mtr;
        u.close_rect = close_rect;
        u.view_list_rect = view_list_rect;
        u.view_tree_rect = view_tree_rect;
        u.sidebar_toggle_rect = sb_toggle;
        u.sidebar_items = sidebar_items;
        u.detail_req_rows.clear();
    });

    // ---- 底栏内容（按视图上下文）----
    match view_mode {
        ViewMode::List => {
            let order = engine::list_order_for_category(st_ref, cat_key.as_deref());
            let tracked_title = engine::tracked_quest_index(st_ref)
                .and_then(|i| quests.get(i))
                .map(|q| q.title)
                .unwrap_or("无");
            let txt = match banner_now() {
                Some(b) => b,
                None if syncing => "正在同步任务进度…".to_string(),
                None => format!("{cat_name}: {} 个任务 · 追踪：{} · 点行切换追踪", order.len(), tracked_title),
            };
            let col = if banner_now().is_some() { COL_GREEN } else if syncing { COL_DIM } else { COL_CYAN };
            draw.text(&fit_text(draw, &txt, bb[2] - 12.0), [bb[0] + 6.0, bb[1] + 5.0], col, false);
        }
        ViewMode::Tree => {
            // 节点树工具按钮：`-`、缩放百分比（点击重置）、`+`、居中、重置视图；右侧显示节点数
            let tool_zoom_out = [bb[0] + 4.0, bb[1] + 2.0, 22.0, bb[3] - 4.0];
            let tool_zoom_reset = [bb[0] + 28.0, bb[1] + 2.0, 42.0, bb[3] - 4.0];
            let tool_zoom_in = [bb[0] + 72.0, bb[1] + 2.0, 22.0, bb[3] - 4.0];
            let tool_center = [bb[0] + 98.0, bb[1] + 2.0, 52.0, bb[3] - 4.0];
            let tool_reset = [bb[0] + 154.0, bb[1] + 2.0, 58.0, bb[3] - 4.0];
            let z_pct = with_ui(|u| u.tree.zoom_percent());
            draw_btn(draw, tool_zoom_out, "−", hit(tool_zoom_out, m[0], m[1]), false, COL_BTN);
            draw_btn(draw, tool_zoom_reset, &format!("{z_pct}%"), hit(tool_zoom_reset, m[0], m[1]), false, COL_BTN);
            draw_btn(draw, tool_zoom_in, "+", hit(tool_zoom_in, m[0], m[1]), false, COL_BTN);
            draw_btn(draw, tool_center, "居中", hit(tool_center, m[0], m[1]), false, COL_BTN);
            draw_btn(draw, tool_reset, "重置视图", hit(tool_reset, m[0], m[1]), false, COL_BTN);
            // 触屏水平平移兜底按钮：Android 触控菜单手势只合成纵向 scroll[1]（收不到 dx），
            // 因此提供 ← / → 按钮让单手也能横向移动节点树（不影响上面已固化的 zoom/居中/重置坐标）。
            let tool_pan_left = [bb[0] + 216.0, bb[1] + 2.0, 22.0, bb[3] - 4.0];
            let tool_pan_right = [bb[0] + 241.0, bb[1] + 2.0, 22.0, bb[3] - 4.0];
            draw_btn(draw, tool_pan_left, "←", hit(tool_pan_left, m[0], m[1]), false, COL_BTN);
            draw_btn(draw, tool_pan_right, "→", hit(tool_pan_right, m[0], m[1]), false, COL_BTN);
            let node_count = category_node_count(cat_key.as_deref());
            let stats = match banner_now() {
                Some(b) => b,
                None => format!("{node_count} 节点 · 拖动/←→ 平移 · 点节点看详情"),
            };
            let stats_x = tool_pan_right[0] + tool_pan_right[2] + 6.0;
            let stats_max = (bb[0] + bb[2] - stats_x - 4.0).max(20.0);
            draw.text(&fit_text(draw, &stats, stats_max), [stats_x, bb[1] + 5.0], COL_DIM, false);
            with_ui(|u| {
                u.tool_zoom_out = tool_zoom_out;
                u.tool_zoom_reset = tool_zoom_reset;
                u.tool_zoom_in = tool_zoom_in;
                u.tool_center = tool_center;
                u.tool_reset = tool_reset;
                u.tool_pan_left = tool_pan_left;
                u.tool_pan_right = tool_pan_right;
            });
        }
    }

    // ---- 主内容区 ----
    let main = mtr.main;
    match view_mode {
        ViewMode::List => draw_list_view(draw, host, main, m, st_ref, cat_key.as_deref()),
        ViewMode::Tree => draw_tree_view(draw, host, main, m, st_ref, cat_key.as_deref()),
    }
}

fn draw_sidebar_item(
    d: &mut dyn DrawContext,
    r: [f32; 4],
    label: &str,
    done: usize,
    total: usize,
    active: bool,
    hovered: bool,
    quests: &[QuestDef],
    st: &PlayerQuestState,
    cat: Option<&str>,
) {
    let bg = if active { COL_SIDEBAR_SEL } else if hovered { COL_ROW_HOVER } else { COL_SIDEBAR };
    fill_r(d, r, bg);
    if active {
        fill_r(d, [r[0], r[1], 2.5, r[3]], COL_ACCENT);
        border_r(d, r, COL_ACCENT);
    }
    let text_col = if active { COL_ACCENT } else { COL_TEXT };
    // 首字小方块（分类图标位）
    let icon_r = [r[0] + 5.0, r[1] + 3.0, 16.0, 16.0];
    fill_r(d, icon_r, 0xCC26324A);
    let first = label.chars().next().unwrap_or('?').to_string();
    d.text(&first, [icon_r[0] + 3.0, icon_r[1] + 4.0], text_col, false);

    let progress_txt = format!("{done}/{total}");
    let pw = d.text_width(&progress_txt);
    let px = r[0] + r[2] - pw - 4.0;
    d.text(&progress_txt, [px, r[1] + 6.0], if done == total && total > 0 { COL_GREEN } else { COL_DIM }, false);

    let title_x = icon_r[0] + icon_r[2] + 4.0;
    let title_max = (px - title_x - 3.0).max(10.0);
    d.text(&fit_text(d, label, title_max), [title_x, r[1] + 6.0], text_col, false);

    // 完成度微条
    if total > 0 {
        let bw = (r[2] - 10.0).max(10.0);
        let ratio = done as f32 / total as f32;
        fill_r(d, [r[0] + 5.0, r[1] + r[3] - 2.0, bw, 1.2], COL_BAR_BG);
        if ratio > 0.0 {
            fill_r(d, [r[0] + 5.0, r[1] + r[3] - 2.0, bw * ratio, 1.2], if ratio >= 1.0 { COL_GREEN } else { COL_ACCENT });
        }
    }
    let _ = (quests, st, cat);
}

fn draw_btn(draw: &mut dyn DrawContext, r: [f32; 4], label: &str, hovered_or_hl: bool, active: bool, base: u32) {
    let bg = if active { COL_BTN_ACTIVE } else if hovered_or_hl { COL_ROW_HOVER } else { base };
    fill_r(draw, r, bg);
    border_r(draw, r, if active { COL_ACCENT } else { COL_BORDER });
    let tw = draw.text_width(label).min(r[2] - 4.0);
    let tx = r[0] + (r[2] - tw).max(4.0) * 0.5;
    draw.text(
        &fit_text(draw, label, r[2] - 6.0),
        [tx, r[1] + (r[3] - 9.0).max(2.0) * 0.5],
        if active { COL_ACCENT } else { COL_TEXT },
        false,
    );
}

// ============================================================================
// 列表视图（宽行卡片）
// ============================================================================

fn draw_list_view(
    draw: &mut dyn DrawContext,
    host: &dyn ClientHost,
    area: [f32; 4],
    m: [f32; 2],
    st: &PlayerQuestState,
    cat_filter: Option<&str>,
) {
    let row_h = 52.0f32;
    let row_gap = 5.0f32;
    let order = engine::list_order_for_category(st, cat_filter);
    let total_h = if order.is_empty() {
        0.0
    } else {
        order.len() as f32 * row_h + (order.len() - 1) as f32 * row_gap
    };
    let max_scroll = (total_h - area[3]).max(0.0);
    let (scroll, selected_node, detail_open) = with_ui(|u| {
        u.list_scroll = u.list_scroll.clamp(0.0, max_scroll);
        u.list_max_scroll = max_scroll;
        u.list_view_rect = area;
        u.rows.clear();
        u.detail_open = u.selected_node.is_some();
        if u.selected_node.is_none() {
            u.detail_panel_rect = [0.0; 4];
            u.detail_track_rect = [0.0; 4];
            u.detail_close_rect = [0.0; 4];
            u.detail_req_rows.clear();
        }
        (u.list_scroll, u.selected_node, u.detail_open)
    });

    // 列表视图下，被选中的行右侧会滑出详情抽屉（覆盖在列表右侧，主视图仍保留 ≥66%）
    let dw = if detail_open { detail_width(area[2]) + 4.0 } else { 0.0 };
    let list_visible = [area[0], area[1], (area[2] - dw).max(80.0), area[3]];

    let mut rows_cache = Vec::new();
    let _ = draw.with_scissor(area, &mut |d| {
        let mut y = area[1] - scroll;
        for &qi in &order {
            let r = [area[0] + 4.0, y, (area[2] - 8.0 - dw).max(80.0), row_h];
            y += row_h + row_gap;
            rows_cache.push((qi, r));
            if r[1] + r[3] < area[1] || r[1] > area[1] + area[3] {
                continue;
            }
            draw_list_row(host, d, r, qi, st, hit(r, m[0], m[1]), selected_node == Some(qi));
        }
    });
    with_ui(|u| u.rows = rows_cache);

    if order.is_empty() {
        draw.text("该分类下暂无任务。", [area[0] + 12.0, area[1] + 14.0], COL_DIM, false);
    } else if max_scroll > 0.5 {
        let track_h = area[3];
        let thumb_h = (track_h * (track_h / total_h)).clamp(18.0, track_h);
        let ty = area[1] + (track_h - thumb_h) * (scroll / max_scroll);
        fill_r(draw, [area[0] + area[2] - 3.0, ty, 3.0, thumb_h], COL_ACCENT);
    }

    // 详情抽屉（列表视图）
    if detail_open {
        if let Some(sel) = selected_node {
            let panel_x = list_visible[0] + list_visible[2];
            draw_detail_drawer(draw, host, [panel_x, area[1], area[2] - (panel_x - area[0]), area[3]], m, sel, st);
        }
    }
}

fn draw_list_row(
    host: &dyn ClientHost,
    d: &mut dyn DrawContext,
    r: [f32; 4],
    qi: usize,
    st: &PlayerQuestState,
    hovered: bool,
    selected: bool,
) {
    let quests = crate::quests_gen::QUESTS;
    let q = &quests[qi];
    let status = engine::status_of(st, qi);
    let explicit_tracked = st.tracked_index() == Some(qi)
        && status != QuestStatus::Completed
        && status != QuestStatus::Locked;

    fill_r(d, r, if explicit_tracked { COL_ROW_TRACKED } else if hovered { COL_ROW_HOVER } else { COL_ROW });
    border_r(d, r, if selected { COL_ACCENT } else if explicit_tracked { COL_ACCENT } else { 0xFF313C52 });
    let sc = status_color(status);
    fill_r(d, [r[0], r[1], 3.0, r[3]], sc);

    let [x, y, w, h] = r;
    // 图标
    fill_r(d, [x + 6.0, y + 8.0, 36.0, 36.0], 0xFF141A26);
    let mut icon_ok = false;
    if let Some(ik) = item_key_of(host, q.icon) {
        icon_ok = d.item(ik, [x + 10.0, y + 12.0], 28.0);
    }
    if !icon_ok {
        d.text("?", [x + 21.0, y + 19.0], COL_DIM, false);
    }

    // 右侧：状态徽章 + priority 星标
    let (badge, bcol) = status_badge_text(status, explicit_tracked);
    let bw = d.text_width(badge) + 10.0;
    let badge_r = [x + w - bw - 6.0, y + 5.0, bw, 15.0];
    fill_r(d, badge_r, 0x66000000);
    border_r(d, badge_r, bcol);
    d.text(badge, [badge_r[0] + 5.0, badge_r[1] + 3.0], bcol, false);
    let mut right_used = bw + 10.0;

    let pri = pri_text(q.priority);
    if !pri.is_empty() {
        let pw = d.text_width(&pri) + 4.0;
        d.text(&pri, [badge_r[0] - pw - 2.0, y + 7.0], COL_ACCENT, false);
        right_used += pw + 2.0;
    }

    let tx = x + 48.0;
    let tw_max = (w - 48.0 - right_used - 6.0).max(50.0);
    let tcol = match status {
        QuestStatus::Locked => COL_LOCKED,
        QuestStatus::Completed => COL_GREEN,
        _ => COL_TEXT,
    };
    d.text(&fit_text(d, q.title, tw_max), [tx, y + 6.0], tcol, true);

    // 第二行：目标进度 或 前置缺失提示（含跨分类前置）
    let line2 = if status == QuestStatus::Locked {
        let missing: Vec<String> = q
            .requires
            .iter()
            .filter_map(|r| {
                let i = find_quest(quests, r)?;
                if st.is_done(i) {
                    return None;
                }
                let cat_tag = if engine::category_of(&quests[i]) != engine::category_of(q) {
                    format!("·{}", category_label(engine::category_of(&quests[i])))
                } else {
                    String::new()
                };
                Some(format!("{}{}", quests[i].title, cat_tag))
            })
            .collect();
        if missing.is_empty() {
            format!("分类：{}", category_label(engine::category_of(q)))
        } else {
            format!("前置未满足：{}", missing.join("、"))
        }
    } else {
        q.objectives
            .iter()
            .enumerate()
            .map(|(oi, _)| objective_line_text(q, st, qi, oi))
            .collect::<Vec<_>>()
            .join("  ")
    };
    d.text(
        &fit_text(d, &line2, tw_max + right_used * 0.0),
        [tx, y + 20.0],
        if status == QuestStatus::Locked { COL_LOCKED } else { COL_TEXT },
        false,
    );

    // 第三行：进度条 + 分类/奖励提示
    let ratio = quest_progress_ratio(q, st, qi, status);
    let bar_w = (tw_max * 0.32).clamp(40.0, 130.0);
    fill_r(d, [tx, y + h - 9.0, bar_w, 4.0], COL_BAR_BG);
    if ratio > 0.0 {
        fill_r(d, [tx, y + h - 9.0, bar_w * ratio, 4.0], sc);
    }
    let info_x = tx + bar_w + 8.0;
    let info_w = (x + w - info_x - 6.0).max(0.0);
    let info = format!("{} · {}", branch_meta_text(q), reward_text(q));
    d.text(&fit_text(d, &info, info_w), [info_x, y + h - 15.0], COL_DIM, false);
}

// ============================================================================
// 节点树视图
// ============================================================================

fn world_to_screen(origin: [f32; 2], pan: (f32, f32), zoom: f32, wx: f32, wy: f32) -> [f32; 2] {
    [origin[0] + pan.0 + wx * zoom, origin[1] + pan.1 + wy * zoom]
}

fn draw_orth_line(d: &mut dyn DrawContext, from: [f32; 2], to: [f32; 2], color: u32, thickness: f32, dashed: bool) {
    let t = thickness.max(1.0);
    let mid_x = (from[0] + to[0]) * 0.5;
    draw_seg_h(d, from[0], mid_x, from[1], t, color, dashed);
    draw_seg_v(d, mid_x, from[1], to[1], t, color, dashed);
    draw_seg_h(d, mid_x, to[0], to[1], t, color, dashed);
}

fn draw_seg_h(d: &mut dyn DrawContext, x0: f32, x1: f32, y: f32, t: f32, color: u32, dashed: bool) {
    let (a, b) = if x1 >= x0 { (x0, x1) } else { (x1, x0) };
    if b - a < 0.2 {
        return;
    }
    if !dashed {
        d.fill([a, y - t * 0.5, b - a, t], color);
    } else {
        let mut x = a;
        while x < b {
            let end = (x + 4.0).min(b);
            d.fill([x, y - t * 0.5, end - x, t], color);
            x += 7.0;
        }
    }
}

fn draw_seg_v(d: &mut dyn DrawContext, x: f32, y0: f32, y1: f32, t: f32, color: u32, dashed: bool) {
    let (a, b) = if y1 >= y0 { (y0, y1) } else { (y1, y0) };
    if b - a < 0.2 {
        return;
    }
    if !dashed {
        d.fill([x - t * 0.5, a, t, b - a], color);
    } else {
        let mut y = a;
        while y < b {
            let end = (y + 4.0).min(b);
            d.fill([x - t * 0.5, y, t, end - y], color);
            y += 7.0;
        }
    }
}

fn draw_tree_view(
    draw: &mut dyn DrawContext,
    host: &dyn ClientHost,
    area: [f32; 4],
    m: [f32; 2],
    st: &PlayerQuestState,
    cat_filter: Option<&str>,
) {
    // 主区域全画布（底栏工具条已在 `draw_screen` 里画好）
    let canvas_rect = area;
    let quests = crate::quests_gen::QUESTS;
    let layout = layout_tree_in(quests, cat_filter).with_status(st);
    let content = layout.content_size();
    let (pan, zoom, selected_qi) = with_ui(|u| {
        u.canvas_rect = canvas_rect;
        u.tree_content = content;
        (u.tree.pan, u.tree.zoom, u.selected_node.filter(|&i| i < quests.len()))
    });

    let origin = [canvas_rect[0], canvas_rect[1]];
    fill_r(draw, canvas_rect, COL_CANVAS);

    let mut drawn_nodes_rects: Vec<(usize, [f32; 4])> = Vec::new();

    // 裁剪区外扩 4px：靠近画布边缘的节点边框/选中金边/连线不会被裁掉一两条边。
    let clip = crate::ui_logic::tree_clip_rect(canvas_rect);
    let _ = draw.with_scissor(clip, &mut |d| {
        // 网格背景点
        let grid = 36.0 * zoom;
        if grid > 8.0 {
            let start_gx = ((origin[0] + pan.0) / grid).floor() * grid;
            let start_gy = ((origin[1] + pan.1) / grid).floor() * grid;
            let mut gx = start_gx - origin[0];
            while gx < canvas_rect[2] {
                let mut gy = start_gy - origin[1];
                while gy < canvas_rect[3] {
                    d.fill([origin[0] + gx, origin[1] + gy, 1.5, 1.5], 0xFF263044);
                    gy += grid;
                }
                gx += grid;
            }
        }

        // 1) 连线
        for e in &layout.edges {
            let Some(g_from) = layout.node(e.from_qi) else { continue };
            let Some(g_to) = layout.node(e.to_qi) else { continue };
            let p0w = [g_from.x + g_from.w, g_from.y + g_from.h * 0.5];
            let p1w = [g_to.x, g_to.y + g_to.h * 0.5];
            let p0 = world_to_screen(origin, pan, zoom, p0w[0], p0w[1]);
            let p1 = world_to_screen(origin, pan, zoom, p1w[0], p1w[1]);
            let minx = p0[0].min(p1[0]);
            let maxx = p0[0].max(p1[0]);
            let miny = p0[1].min(p1[1]) - 60.0;
            let maxy = p0[1].max(p1[1]) + 60.0;
            let bbox = [minx, miny, (maxx - minx).max(1.0), (maxy - miny).max(1.0)];
            if !rect_overlap(bbox, canvas_rect) {
                continue;
            }
            // 连线颜色按目标分支区分；可选支线 / 未满足前置用虚线（可选支线更淡）
            let bcol = branch_color(lane_of(&quests[e.to_qi]));
            let (col, th, dashed) = if e.satisfied {
                let a = if e.optional { 0x99 } else { 0xDD };
                ((a << 24) | (bcol & 0x00FF_FFFF), 2.2f32 * zoom.sqrt(), e.optional)
            } else if e.optional {
                (0x7756627A, 1.4f32, true)
            } else {
                ((0xAAu32 << 24) | (bcol & 0x00FF_FFFF), 1.5f32, true)
            };
            draw_orth_line(d, p0, p1, col, th, dashed);
            d.fill([p1[0] - 2.5, p1[1] - 2.5, 5.0, 5.0], col);
        }

        // 2) 可见节点（带 1px 余量判断，避免外扩 scissor 中贴边节点被遗漏）
        let cull_view = clip;
        for n in layout.visible_nodes(pan, zoom, origin, cull_view) {
            let p = world_to_screen(origin, pan, zoom, n.x, n.y);
            let r = [p[0], p[1], n.w * zoom, n.h * zoom];
            drawn_nodes_rects.push((n.qi, r));
            draw_node_card(host, d, r, n.qi, st, zoom, selected_qi == Some(n.qi), cat_filter);
        }
    });

    // 选中金边：在状态边框、状态色条、scissor 之后**最后**绘制（≥2px 四边闭合，绝不被盖住）
    if let Some(sel) = selected_qi {
        if let Some((_, r)) = drawn_nodes_rects.iter().find(|(q, _)| *q == sel) {
            let g = crate::ui_logic::selected_outline_rect(*r);
            border_thick_r(draw, g, 0x66FFD166, 4.0);
            border_thick_r(draw, g, COL_ACCENT, crate::ui_logic::SELECTED_BORDER_W);
        }
    }

    // 高亮缺失前置节点（金色双层边框，粗于普通边框）
    let hl = with_ui(|u| u.highlight_req);
    if let Some(hqi) = hl {
        if let Some((_, r)) = drawn_nodes_rects.iter().find(|(q, _)| *q == hqi) {
            border_thick_r(draw, [r[0] - 2.0, r[1] - 2.0, r[2] + 4.0, r[3] + 4.0], COL_ACCENT, 2.0);
            border_thick_r(draw, [r[0] - 4.5, r[1] - 4.5, r[2] + 9.0, r[3] + 9.0], 0xAAFFD166, 1.5);
        }
    }

    let has_detail = selected_qi.is_some();
    with_ui(|u| {
        u.tree_nodes = drawn_nodes_rects;
        u.detail_open = has_detail;
        if !has_detail {
            u.detail_panel_rect = [0.0; 4];
            u.detail_track_rect = [0.0; 4];
            u.detail_close_rect = [0.0; 4];
            u.detail_req_rows.clear();
        }
    });

    // 3) 详情抽屉（选中节点才滑出，右侧覆盖；未选中完全不占画布）
    if let Some(sel) = selected_qi {
        let dw = detail_width(canvas_rect[2]);
        let panel_rect = [canvas_rect[0] + canvas_rect[2] - dw, canvas_rect[1], dw, canvas_rect[3]];
        draw_detail_drawer(draw, host, panel_rect, m, sel, st);
    }
}

fn rect_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

fn draw_node_card(
    host: &dyn ClientHost,
    d: &mut dyn DrawContext,
    r: [f32; 4],
    qi: usize,
    st: &PlayerQuestState,
    zoom: f32,
    selected: bool,
    cat_filter: Option<&str>,
) {
    let quests = crate::quests_gen::QUESTS;
    let q = &quests[qi];
    let status = engine::status_of(st, qi);
    let sc = status_color(status);

    let _ = selected; // 选中金边统一由 draw_tree_view 在所有边框之后绘制，避免被状态色条/边框覆盖
    fill_r(d, r, if status == QuestStatus::Locked { 0xFF1A2030 } else { COL_ROW });
    border_r(d, r, sc);
    // 状态色条从边框内侧开始，不压左边框
    fill_r(d, [r[0] + 1.0, r[1] + 1.0, 2.5 * zoom, (r[3] - 2.0).max(0.0)], sc);

    let icon_sz = (24.0 * zoom).clamp(12.0, 34.0);
    if let Some(ik) = item_key_of(host, q.icon) {
        let _ = d.item(ik, [r[0] + 5.0 * zoom, r[1] + 6.0 * zoom], icon_sz);
    }

    let fs = zoom.clamp(0.55, 1.4);
    let tx = r[0] + icon_sz + 9.0 * zoom;

    // 状态徽章
    let badge = status_label_short(status);
    let badge_w = d.text_width(badge) * fs + 8.0 * zoom;
    let bx = r[0] + r[2] - badge_w - 4.0 * zoom;
    fill_r(d, [bx, r[1] + 4.0 * zoom, badge_w, 13.0 * zoom], 0x88000000);
    d.text_scaled(badge, [bx + 4.0 * zoom, r[1] + 6.5 * zoom], fs, sc, false);

    let title_max = (bx - tx - 3.0).max(18.0);
    d.text_scaled(
        &fit_text_scaled(d, q.title, title_max, fs),
        [tx, r[1] + 7.0 * zoom],
        fs,
        if status == QuestStatus::Locked { COL_LOCKED } else { COL_TEXT },
        true,
    );

    // 进度
    let (cur, target) = primary_progress(q, st, qi);
    let prog = format!("{cur}/{target}");
    d.text_scaled(&prog, [tx, r[1] + 26.0 * zoom], fs, sc, false);

    // priority 星标
    let pri = pri_text(q.priority);
    if !pri.is_empty() {
        let pw = d.text_width(&pri) * fs;
        d.text_scaled(
            &pri,
            [(r[0] + r[2] - pw - 5.0 * zoom).max(tx + 30.0), r[1] + 26.0 * zoom],
            fs,
            COL_ACCENT,
            false,
        );
    }

    // 进度条
    let bar_x = r[0] + 5.0 * zoom;
    let bar_w = (r[2] - 10.0 * zoom).max(16.0);
    let by = r[1] + 45.0 * zoom;
    fill_r(d, [bar_x, by, bar_w, 4.0 * zoom], COL_BAR_BG);
    if target > 0 && status != QuestStatus::Locked {
        fill_r(d, [bar_x, by, bar_w * (cur.min(target) as f32 / target as f32), 4.0 * zoom], sc);
    }

    // 底部：分类或跨分类前置提示
    let bottom = if status == QuestStatus::Locked {
        let cross: Vec<String> = q
            .requires
            .iter()
            .filter_map(|req| {
                let i = find_quest(quests, req)?;
                if st.is_done(i) {
                    return None;
                }
                if let Some(cf) = cat_filter {
                    if engine::category_of(&quests[i]) != cf {
                        return Some(category_label(engine::category_of(&quests[i])));
                    }
                }
                None
            })
            .collect();
        if !cross.is_empty() {
            format!("前置在：{}", cross.join("、"))
        } else {
            branch_meta_text(q)
        }
    } else {
        branch_meta_text(q)
    };
    if q.optional {
        // 可选支线：左下角加「可选」小标签
        let ow = d.text_width("可选") * fs * 0.85 + 6.0 * zoom;
        let or_r = [r[0] + 5.0 * zoom, r[1] + 54.0 * zoom, ow, 11.0 * zoom];
        fill_r(d, or_r, 0x662A3752);
        border_r(d, or_r, branch_color(lane_of(q)));
        d.text_scaled("可选", [or_r[0] + 3.0 * zoom, or_r[1] + 1.5 * zoom], fs * 0.85, COL_DIM, false);
    }
    d.text_scaled(
        &fit_text_scaled(d, &bottom, r[2] - 10.0 * zoom, fs * 0.9),
        [bar_x + if q.optional { 26.0 * zoom } else { 0.0 }, r[1] + 56.0 * zoom],
        fs * 0.9,
        COL_DIM,
        false,
    );
}

fn status_label_short(s: QuestStatus) -> &'static str {
    match s {
        QuestStatus::Locked => "未解锁",
        QuestStatus::Unlocked => "已解锁",
        QuestStatus::Active => "进行中",
        QuestStatus::Completed => "已完成",
    }
}

fn fit_text_scaled(d: &dyn DrawContext, s: &str, max_w: f32, fs: f32) -> String {
    if max_w <= 4.0 {
        return String::new();
    }
    if d.text_width(s) * fs <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        let next = format!("{out}{ch}…");
        if d.text_width(&next) * fs > max_w {
            break;
        }
        out.push(ch);
    }
    format!("{out}…")
}

// ============================================================================
// 详情抽屉（点节点/行才显示，宽约 150~200 逻辑像素）
// ============================================================================

/// 计算详情抽屉的内容行数与逐项 y 位置（`draw_detail_drawer` 与单测共用，保证同一套逻辑）。
pub(crate) fn compute_detail_layout(
    draw: &dyn DrawContext,
    q: &QuestDef,
    pw: f32,
    start_y: f32,
    limit_y: f32,
) -> (Vec<String>, f32, Vec<String>, Vec<usize>, crate::ui_logic::DetailLayoutPos) {
    let quests = crate::quests_gen::QUESTS;
    let icon_sz = 24.0f32;
    let title_x = 6.0 + icon_sz + 5.0;
    let title_max = (pw - title_x - 5.0).max(40.0);
    let mut title_lines = wrap_cn(draw, q.title, title_max, 2);
    if title_lines.is_empty() {
        title_lines = vec![String::new()];
    }
    let full_desc = wrap_cn(draw, q.desc, pw - 12.0, 2);
    let req_items: Vec<usize> = q
        .requires
        .iter()
        .filter_map(|r| find_quest(quests, r))
        .collect();
    let has_pri = !pri_text(q.priority).is_empty();
    // 小屏/大字模式下优先压缩描述行数，保证目标/前置/奖励一定可见（奖励绝不被截掉）。
    let mut desc_lines = full_desc.clone();
    let mut lay = detail_layout(
        start_y, limit_y, title_lines.len(), desc_lines.len(), q.objectives.len(), req_items.len(), has_pri,
    );
    while lay.reward_y.is_none() && !desc_lines.is_empty() {
        desc_lines.pop();
        lay = detail_layout(
            start_y, limit_y, title_lines.len(), desc_lines.len(), q.objectives.len(), req_items.len(), has_pri,
        );
    }
    (title_lines, title_max, desc_lines, req_items, lay)
}

fn draw_detail_drawer(
    draw: &mut dyn DrawContext,
    host: &dyn ClientHost,
    panel_rect: [f32; 4],
    m: [f32; 2],
    qi: usize,
    st: &PlayerQuestState,
) {
    let quests = crate::quests_gen::QUESTS;
    let q = &quests[qi];
    let status = engine::status_of(st, qi);
    let sc = status_color(status);

    let [px, py, pw, ph] = panel_rect;
    fill_r(draw, panel_rect, COL_DETAIL);
    border_r(draw, panel_rect, sc);
    fill_r(draw, [px, py, pw, 2.5], sc);

    // 关闭按钮：顶栏右缘已内缩避开触控 Back；详情内关闭按钮放在抽屉右上（抽屉不在右上角，无冲突）
    let close_rect = [px + pw - 42.0, py + 4.0, 38.0, 18.0];
    draw_btn(draw, close_rect, "关闭", hit(close_rect, m[0], m[1]), false, COL_BTN_RED);

    let mut detail_req_rows: Vec<(usize, [f32; 4])> = Vec::new();
    let track_h = 22.0f32;
    let track_rect = [px + 5.0, py + ph - track_h - 4.0, pw - 10.0, track_h];

    // 标题区域：图标 + 标题（最多 2 行，允许“第一步：采集原木”完整显示）
    let icon_sz = 24.0f32;
    let icon_r = [px + 6.0, py + 6.0, icon_sz, icon_sz];
    let title_x = icon_r[0] + icon_sz + 5.0;
    let limit_y = py + ph - track_h - 6.0;
    let start_y = py + 6.0 + DETAIL_TITLE_BLOCK_H;
    let (title_lines, title_max, desc_lines, req_items, lay) =
        compute_detail_layout(draw, q, pw, start_y, limit_y);

    let _ = draw.with_scissor([px, py, pw, (ph - track_h - 6.0).max(10.0)], &mut |d| {
        fill_r(d, icon_r, 0xFF141A26);
        if let Some(ik) = item_key_of(host, q.icon) {
            let _ = d.item(ik, [icon_r[0] + 2.0, icon_r[1] + 2.0], icon_sz - 4.0);
        }
        // 标题 1~2 行：逐行 fit_text（不硬截断到一行）
        for (i, y) in lay.title_ys.iter().enumerate() {
            let line = title_lines.get(i).cloned().unwrap_or_default();
            d.text(
                &fit_text(d, &line, title_max),
                [title_x, *y],
                if status == QuestStatus::Locked { COL_LOCKED } else { COL_TEXT },
                true,
            );
        }
        // 状态 · 分类 · 分支（可选）一行，不再压标题；priority 星标同行右对齐，绝不压描述
        let pri = pri_text(q.priority);
        let pri_w = if pri.is_empty() { 0.0 } else { d.text_width(&pri) + 4.0 };
        if let Some(y) = lay.badge_y {
            let badge = detail_badge_text(q, status);
            d.text(&fit_text(d, &badge, (pw - 12.0 - pri_w).max(20.0)), [px + 6.0, y], sc, false);
        }
        if let Some(y) = lay.pri_y {
            if !pri.is_empty() {
                let tw = d.text_width(&pri);
                d.text(&pri, [px + pw - tw - 5.0, y], COL_ACCENT, false);
            }
        }
        // 描述
        for (i, y) in lay.desc_ys.iter().enumerate() {
            if let Some(l) = desc_lines.get(i) {
                d.text(&fit_text(d, l, pw - 12.0), [px + 6.0, *y], COL_DIM, false);
            }
        }
        // 目标进度
        for (oi, y) in lay.obj_ys.iter().enumerate() {
            let line = objective_line_text(q, st, qi, oi);
            d.text(&fit_text(d, &line, pw - 12.0), [px + 6.0, *y], COL_TEXT, false);
        }
        // 前置列表
        let mut ri = 0usize;
        if let Some(y) = lay.req_head_y {
            d.text("前置（点按跳转）：", [px + 6.0, y], COL_DIM, false);
        }
        for (r_i, rqi) in req_items.iter().enumerate() {
            let Some(y) = lay.req_ys.get(r_i).copied() else { continue };
            let rq = &quests[*rqi];
            let ok = st.is_done(*rqi);
            let rcol = if ok { COL_GREEN } else { COL_LOCKED };
            let cross = engine::category_of(rq) != engine::category_of(q);
            let tag = if cross {
                format!(" [{}]", category_label(engine::category_of(rq)))
            } else if !rq.branch.is_empty() && rq.branch != q.branch {
                format!(" [{}]", quest_branch_label(rq))
            } else {
                String::new()
            };
            let rr = [px + 6.0, y, pw - 12.0, DETAIL_REQ_ROW_H - 1.0];
            detail_req_rows.push((*rqi, rr));
            fill_r(d, rr, 0x44182030);
            let prefix = if ok { "✔ " } else { "✘ " };
            d.text(
                &fit_text(d, &format!("{prefix}{}{}", rq.title, tag), pw - 18.0),
                [px + 8.0, y + 2.0],
                rcol,
                false,
            );
            ri += 1;
        }
        let _ = ri;
        // 奖励（中文名×数量、经验N）
        if let Some(y) = lay.reward_y {
            let rw = format!("奖励：{}", reward_text(q));
            d.text(&fit_text(d, &rw, pw - 12.0), [px + 6.0, y], COL_ACCENT, false);
        }
    });

    // 追踪按钮
    let can_track = matches!(status, QuestStatus::Unlocked | QuestStatus::Active);
    let is_tracked = st.tracked_index() == Some(qi);
    let track_label = match status {
        QuestStatus::Completed => "已完成",
        QuestStatus::Locked => "缺前置（点看原因）",
        _ => {
            if is_tracked { "正在追踪" } else { "追踪此任务" }
        }
    };
    draw_btn(
        draw,
        track_rect,
        track_label,
        hit(track_rect, m[0], m[1]) || (can_track && is_tracked),
        can_track && is_tracked,
        if can_track { COL_BTN } else { 0xFF2A2F3A },
    );

    with_ui(|u| {
        u.detail_panel_rect = panel_rect;
        u.detail_track_rect = track_rect;
        u.detail_close_rect = close_rect;
        u.detail_req_rows = detail_req_rows;
    });
}
