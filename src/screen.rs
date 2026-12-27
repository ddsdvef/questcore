//! 右上角 HUD（展开 / 折叠）与触屏优先任务书界面（分类页签、列表视图、节点树视图）。
//!
//! 重要约定：
//! - HUD 与任务屏都接收调用方传入的同一份 `ui_state_snapshot()`，不在内部另造默认进度；
//! - 触屏交互：press 只记候选，drag 超阈值进滚动/平移并取消点击，release 落点仍在原目标才执行；
//! - 节点树与列表都通过 `with_scissor` 裁剪，且只绘制与可视区域相交的行/节点/连线。

use std::sync::Mutex;

use mod_api::*;

use crate::engine::{self, QuestStatus};
use crate::quest::{canon_id, category_label, find_quest, QuestDef};
use crate::state::PlayerQuestState;
use crate::tree::{layout_tree_in, COL_STEP, ROW_STEP};
use crate::{big_text_enabled, banner_now, queue_cmd, request_close, show_banner, ui_state_snapshot};

// ============================================================================
// 颜色（0xAARRGGBB）
// ============================================================================

const COL_BG: u32 = 0xD0101420;
const COL_HUD_COLLAPSED: u32 = 0x99121824;
const COL_PANEL: u32 = 0xF0181E2C;
const COL_ROW: u32 = 0xFF222A3C;
const COL_ROW_HOVER: u32 = 0xFF2B3550;
const COL_ROW_TRACKED: u32 = 0xFF2E3846;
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

fn status_color(s: QuestStatus) -> u32 {
    match s {
        QuestStatus::Locked => COL_LOCKED,
        QuestStatus::Unlocked => COL_UNLOCKED,
        QuestStatus::Active => COL_CYAN,
        QuestStatus::Completed => COL_GREEN,
    }
}

// ============================================================================
// ScaleDraw（逻辑画布与屏幕缩放）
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

fn hit(r: [f32; 4], x: f32, y: f32) -> bool {
    x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3]
}

fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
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

fn objective_line_text(q: &QuestDef, st: &PlayerQuestState, qi: usize, oi: usize) -> String {
    let Some(o) = q.objectives.get(oi) else { return String::new() };
    let label = if o.label.is_empty() { o.kind.verb_zh() } else { o.label };
    let c = st.current_of(qi, oi).min(o.count);
    format!("{}: {} {}/{}", o.kind.verb_zh(), label, c, o.count)
}

fn pri_text(priority: i32) -> String {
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

// ============================================================================
// HUD：展开 / 折叠 + 真实 GUI 坐标点击热区
// ============================================================================

/// 记录上一次绘制的 HUD 按钮真实 GUI 像素矩形（供 `mouse_button_pre` 命中检测）。
static HUD_TOGGLE_RECTS: Mutex<Vec<[f32; 4]>> = Mutex::new(Vec::new());

pub(crate) fn hud_hit_test(_host: &dyn ClientHost, cursor: [f32; 2]) -> bool {
    HUD_TOGGLE_RECTS
        .lock()
        .ok()
        .map(|v| v.iter().any(|r| hit(*r, cursor[0], cursor[1])))
        .unwrap_or(false)
}

pub(crate) fn draw_hud(
    host: &dyn ClientHost,
    raw_draw: &mut dyn DrawContext,
    st: Option<&PlayerQuestState>,
    show_desc: bool,
    scale: f32,
    y_offset: f32,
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

    let big = big_text_enabled(host);
    let s = (scale.clamp(0.8, 2.0)) * if big { 1.1 } else { 1.0 };
    let collapsed = crate::hud_collapsed_setting(host);

    // text_width 与缩放无关（ScaleDraw 原样透传 inner.text_width），直接用 raw_draw 测量避免重复借用。
    let measure_ref: &dyn DrawContext = raw_draw;

    if collapsed {
        // 折叠态：紧凑单行 "✦ 夜晚试炼 0/5  [+]"，高约 20px（缩放后），半透明底。
        let (cur, target) = primary_progress(q, st, qi);
        let label = format!("✦ {} {}/{}", compact_title(q.title), cur, target);
        let btn_label = "[+]";
        let btn_w = (measure_ref.text_width(btn_label) + 10.0).max(22.0);
        let txt_w = measure_ref.text_width(&label).min(150.0);
        let pw = (txt_w + btn_w + 16.0).clamp(96.0, 230.0);
        let ph = 20.0f32;

        let sw_real = raw_draw.size()[0];
        let pw_real = pw * s;
        let ph_real = ph * s;
        // y_offset 在逻辑像素下传入，乘 s 后作为像素起点；默认 52 逻辑像素避开 K 触控按钮（y 0..48）。
        let px_real = (sw_real - pw_real - 6.0).max(2.0);
        let py_real = y_offset * s.min(1.4);

        let mut sd = ScaleDraw { inner: raw_draw, s };
        let draw = &mut sd;
        let px_l = px_real / s;
        let py_l = py_real / s;
        let pw_l = pw_real / s;
        let ph_l = ph_real / s;

        fill_r(draw, [px_l, py_l, pw_l, ph_l], COL_HUD_COLLAPSED);
        fill_r(draw, [px_l, py_l, 2.0, ph_l], COL_ACCENT);

        let btn_rect_l = [px_l + 4.0, py_l + 1.5, btn_w, ph_l - 3.0];
        fill_r(draw, btn_rect_l, 0x662C3E5E);
        draw.text(btn_label, [btn_rect_l[0] + 4.0, py_l + 5.0], COL_ACCENT, false);

        let text_x = btn_rect_l[0] + btn_w + 5.0;
        let text_max = (px_l + pw_l - text_x - 4.0).max(20.0);
        draw.text(&fit_text(draw, &label, text_max), [text_x, py_l + 5.0], COL_TEXT, true);

        // 折叠态整块胶囊都可以点来展开（大按钮热区，手机触屏友好），写入真实屏幕像素矩形
        if let Ok(mut r) = HUD_TOGGLE_RECTS.lock() {
            r.push([px_real, py_real, pw_real, ph_real]);
        }
        return;
    }

    // 展开态：标题 + x/y + 描述 + 左上角独立折叠小按钮（避开右上角 K 浮层）
    let btn_w = 20.0f32;
    let btn_h = 17.0f32;
    let mut content_w = measure_ref.text_width(q.title) + btn_w + 30.0;
    for (oi, o) in q.objectives.iter().enumerate() {
        let label = if o.label.is_empty() { o.kind.verb_zh() } else { o.label };
        let c = st.current_of(qi, oi).min(o.count);
        let line = format!("{}: {} {}/{}", o.kind.verb_zh(), label, c, o.count);
        content_w = content_w.max(measure_ref.text_width(&line) + 22.0);
        let _ = o;
    }
    let desc_w_limit = 210.0f32.max(content_w);
    let desc_lines = if show_desc && !q.desc.is_empty() {
        wrap_cn(measure_ref, q.desc, desc_w_limit - 16.0, 2)
    } else {
        Vec::new()
    };
    for l in &desc_lines {
        content_w = content_w.max(measure_ref.text_width(l) + 20.0);
    }

    let mut sd = ScaleDraw { inner: raw_draw, s };
    let draw = &mut sd;
    let [sw, sh] = draw.size();

    let pw = content_w.clamp(150.0, (sw * 0.68).max(150.0));
    let header_h = 20.0f32;
    let row_h = 15.0f32;
    let desc_h = desc_lines.len() as f32 * 13.0;
    let ph = (header_h + q.objectives.len() as f32 * row_h + desc_h + 11.0).min(sh - y_offset - 6.0).max(42.0);
    let px = sw - pw - 6.0;
    let py = y_offset.clamp(0.0, (sh - ph - 2.0).max(0.0));

    fill_r(draw, [px, py, pw, ph], COL_BG);
    fill_r(draw, [px, py, 2.5, ph], COL_ACCENT);
    border_r(draw, [px, py, pw, ph], 0x50384458);

    // 折叠按钮：放在标题行最左侧，[–] 大图标，避免与右侧 K 虚拟键提示重叠。
    let btn_rect_l = [px + 4.0, py + 2.0, btn_w, btn_h];
    fill_r(draw, btn_rect_l, 0x66304460);
    border_r(draw, btn_rect_l, 0x553C5A80);
    draw.text("–", [btn_rect_l[0] + 7.0, btn_rect_l[1] + 3.0], COL_ACCENT, false);

    let title_x = btn_rect_l[0] + btn_w + 5.0;
    let title = format!("◆ {}", q.title);
    draw.text(&fit_text(draw, &title, (px + pw - title_x - 5.0).max(30.0)), [title_x, py + 5.0], COL_ACCENT, true);

    let mut cy = py + header_h;
    let bottom_limit = py + ph - 4.0;
    for (oi, o) in q.objectives.iter().enumerate() {
        if cy + row_h > bottom_limit {
            break;
        }
        let c = st.current_of(qi, oi).min(o.count);
        let ratio = if o.count > 0 { c as f32 / o.count as f32 } else { 1.0 };
        let label = if o.label.is_empty() { o.kind.verb_zh() } else { o.label };
        let text = format!("{}: {} {}/{}", o.kind.verb_zh(), label, c, o.count);
        let col = if ratio >= 1.0 { COL_GREEN } else { COL_TEXT };
        draw.text(&fit_text(draw, &text, pw - 14.0), [px + 7.0, cy + 1.0], col, true);
        let bw = pw - 14.0;
        fill_r(draw, [px + 7.0, cy + 13.5, bw, 1.8], COL_BAR_BG);
        if ratio > 0.0 {
            fill_r(draw, [px + 7.0, cy + 13.5, bw * ratio, 1.8], if ratio >= 1.0 { COL_GREEN } else { COL_CYAN });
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

    // 折叠按钮矩形转成真实屏幕 GUI 像素
    let btn_px = px * s + 4.0 * s;
    let btn_py = py * s + 2.0 * s;
    let btn_pw = btn_w * s + 4.0; // 外扩 2px 更容易点中
    let btn_ph = btn_h * s + 4.0;
    if let Ok(mut r) = HUD_TOGGLE_RECTS.lock() {
        r.push([btn_px - 2.0, btn_py - 2.0, btn_pw, btn_ph]);
    }
}

// ============================================================================
// 任务书界面状态机
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewMode {
    List,
    Tree,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Close,
    ViewList,
    ViewTree,
    CatTab(Option<String>),
    CatLeft,
    CatRight,
    ListRow(usize),
    TreeNode(usize),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    CenterTracked,
    ResetView,
    DetailTrack,
    DetailClose,
    DetailReq(usize),
}

struct UiState {
    was_open: bool,
    view_mode: ViewMode,
    /// 当前分类筛选：None = 全部
    selected_cat: Option<String>,
    list_scroll: f32,
    list_max_scroll: f32,
    cat_scroll: f32,
    cat_max_scroll: f32,
    /// 节点树世界坐标平移（屏幕像素偏移）与缩放
    pan: (f32, f32),
    zoom: f32,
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
    down_in_catbar: bool,

    // 当前帧几何缓存（逻辑坐标）
    root_rect: [f32; 4],
    close_rect: [f32; 4],
    view_list_rect: [f32; 4],
    view_tree_rect: [f32; 4],
    cat_bar_rect: [f32; 4],
    cat_left_rect: [f32; 4],
    cat_right_rect: [f32; 4],
    cat_tabs: Vec<(Option<String>, [f32; 4])>,
    list_view_rect: [f32; 4],
    rows: Vec<(usize, [f32; 4])>,
    canvas_rect: [f32; 4],
    tool_zoom_in: [f32; 4],
    tool_zoom_out: [f32; 4],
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
            selected_cat: None,
            list_scroll: 0.0,
            list_max_scroll: 0.0,
            cat_scroll: 0.0,
            cat_max_scroll: 0.0,
            pan: (0.0, 0.0),
            zoom: 0.85,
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
            down_in_catbar: false,
            root_rect: [0.0; 4],
            close_rect: [0.0; 4],
            view_list_rect: [0.0; 4],
            view_tree_rect: [0.0; 4],
            cat_bar_rect: [0.0; 4],
            cat_left_rect: [0.0; 4],
            cat_right_rect: [0.0; 4],
            cat_tabs: Vec::new(),
            list_view_rect: [0.0; 4],
            rows: Vec::new(),
            canvas_rect: [0.0; 4],
            tool_zoom_in: [0.0; 4],
            tool_zoom_out: [0.0; 4],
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
    // 分类页签栏（左右翻页箭头优先于页签）
    if u.cat_max_scroll > 0.5 {
        if u.cat_left_rect[2] > 0.0 && hit(u.cat_left_rect, lx, ly) {
            return Some(Target::CatLeft);
        }
        if u.cat_right_rect[2] > 0.0 && hit(u.cat_right_rect, lx, ly) {
            return Some(Target::CatRight);
        }
    }
    if hit(u.cat_bar_rect, lx, ly) {
        for (key, r) in &u.cat_tabs {
            if hit(*r, lx, ly) {
                return Some(Target::CatTab(key.clone()));
            }
        }
        return None;
    }

    // 树工具栏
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
    }

    // 详情面板优先于画布节点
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
        return None; // 空白画布拖动平移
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
        u.down_in_catbar = hit(u.cat_bar_rect, lx, ly);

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
        if u.moved > 7.0 {
            u.dragging = true;
            u.pressed_target = None;
        }
        if u.dragging {
            if u.down_in_canvas {
                // 树画布平移（pan 是世界到屏幕的像素平移量，直接加屏幕逻辑位移）
                u.pan.0 += ldx;
                u.pan.1 += ldy;
                clamp_pan(u);
            } else if u.down_in_list {
                u.list_scroll = (u.list_scroll - ldy).clamp(0.0, u.list_max_scroll.max(0.0));
            } else if u.down_in_catbar {
                u.cat_scroll = (u.cat_scroll - ldx).clamp(0.0, u.cat_max_scroll.max(0.0));
            }
        }
    });
}

fn clamp_pan(u: &mut UiState) {
    let [_, _, cw, ch] = u.canvas_rect;
    // 允许平移但不至于把整张图完全拖丢：限制偏移在 ±(图尺寸) 范围内
    let lim_x = (COL_STEP * 5.0 * u.zoom + cw).max(300.0);
    let lim_y = (ROW_STEP * 8.0 * u.zoom + ch).max(300.0);
    u.pan.0 = u.pan.0.clamp(-lim_x, lim_x);
    u.pan.1 = u.pan.1.clamp(-lim_y, lim_y);
}

pub(crate) fn pointer_up(x: f32, y: f32) {
    let action = with_ui(|u| {
        let s = u.scale.max(0.01);
        let lx = x / s;
        let ly = y / s;
        let down_t = u.down_target.take();
        let moved = u.moved;
        let dragging = u.dragging;
        let empty_canvas_tap = u.down_in_canvas && u.down_target.is_none();
        u.down_pos = None;
        u.pressed_target = None;
        u.dragging = false;
        u.moved = 0.0;
        u.down_in_canvas = false;
        u.down_in_list = false;
        u.down_in_catbar = false;

        if dragging || moved >= 10.0 {
            return None;
        }
        if empty_canvas_tap && !u.detail_open {
            return None;
        }
        let t = down_t?;
        // 松手点必须仍在目标上（空白画布点击关闭详情例外）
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
            });
        }
        Some(Target::ViewTree) => {
            with_ui(|u| {
                u.view_mode = ViewMode::Tree;
            });
            center_tree_on_tracked_or_first(false);
        }
        Some(Target::CatLeft) => {
            with_ui(|u| u.cat_scroll = (u.cat_scroll - 80.0).max(0.0));
        }
        Some(Target::CatRight) => {
            with_ui(|u| u.cat_scroll = (u.cat_scroll + 80.0).min(u.cat_max_scroll.max(0.0)));
        }
        Some(Target::CatTab(key)) => {
            with_ui(|u| {
                u.selected_cat = key.clone();
                u.list_scroll = 0.0;
                u.highlight_req = None;
                // 若当前选中的详情节点不在该分类下，关闭详情面板
                if let Some(sel) = u.selected_node {
                    let in_cat = crate::quests_gen::QUESTS.get(sel).map(|q| match &key {
                        Some(c) => engine::category_of(q) == c.as_str(),
                        None => true,
                    }).unwrap_or(false);
                    if !in_cat {
                        u.selected_node = None;
                    }
                }
            });
            if with_ui(|u| u.view_mode == ViewMode::Tree) {
                center_tree_on_tracked_or_first(true);
            }
        }
        Some(Target::ListRow(qi)) => {
            act_on_quest_click(qi);
        }
        Some(Target::TreeNode(qi)) => {
            with_ui(|u| {
                u.selected_node = Some(qi);
                u.highlight_req = None;
            });
        }
        Some(Target::ZoomIn) => {
            with_ui(|u| u.zoom = (u.zoom * 1.18).clamp(0.45, 1.8));
        }
        Some(Target::ZoomOut) => {
            with_ui(|u| u.zoom = (u.zoom / 1.18).clamp(0.45, 1.8));
        }
        Some(Target::ZoomReset) => {
            with_ui(|u| u.zoom = 0.85);
            center_tree_on_tracked_or_first(true);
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
                u.zoom = 0.85;
                u.pan = (0.0, 0.0);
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
            });
        }
        Some(Target::DetailReq(rqi)) => {
            // 点击前置项：若在当前分类内则直接选中并在画布居中高亮；否则提示并切换筛选
            let quests = crate::quests_gen::QUESTS;
            let Some(rq) = quests.get(rqi) else { return };
            with_ui(|u| {
                u.selected_node = Some(rqi);
                u.highlight_req = Some(rqi);
            });
            let cur_cat = with_ui(|u| u.selected_cat.clone());
            let in_cat = match &cur_cat {
                Some(c) => engine::category_of(rq) == c.as_str(),
                None => true,
            };
            if !in_cat {
                // 切到该前置所属分类并居中
                let cat = engine::category_of(rq).to_string();
                with_ui(|u| u.selected_cat = Some(cat));
                center_tree_on_node(rqi);
            } else {
                center_tree_on_node(rqi);
            }
            show_banner(format!("前置：{}（点击可查看/追踪）", rq.title));
        }
        None => {
            // 点画布空白处：关闭详情面板
            with_ui(|u| {
                if u.detail_open {
                    u.selected_node = None;
                    u.highlight_req = None;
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
        Target::CatTab(key) => u.cat_tabs.iter().find(|(k, _)| k == key).map(|(_, r)| *r),
        Target::CatLeft => Some(u.cat_left_rect),
        Target::CatRight => Some(u.cat_right_rect),
        Target::ListRow(qi) => u.rows.iter().find(|(q, _)| q == qi).map(|(_, r)| *r),
        Target::TreeNode(qi) => u.tree_nodes.iter().find(|(q, _)| q == qi).map(|(_, r)| *r),
        Target::ZoomIn => Some(u.tool_zoom_in),
        Target::ZoomOut => Some(u.tool_zoom_out),
        Target::ZoomReset => Some(u.tool_zoom_reset),
        Target::CenterTracked => Some(u.tool_center),
        Target::ResetView => Some(u.tool_reset),
        Target::DetailTrack => Some(u.detail_track_rect),
        Target::DetailClose => Some(u.detail_close_rect),
        Target::DetailReq(rqi) => u.detail_req_rows.iter().find(|(q, _)| q == rqi).map(|(_, r)| *r),
    }
}

pub(crate) fn scroll_by(dy: f32, mouse: [f32; 2]) {
    with_ui(|u| {
        let s = u.scale.max(0.01);
        let lx = mouse[0] / s;
        let ly = mouse[1] / s;
        if u.view_mode == ViewMode::List && hit(u.list_view_rect, lx, ly) {
            u.list_scroll = (u.list_scroll + dy / s).clamp(0.0, u.list_max_scroll.max(0.0));
        } else if u.view_mode == ViewMode::Tree && hit(u.canvas_rect, lx, ly) {
            u.zoom = (u.zoom * if dy < 0.0 { 1.08 } else { 1.0 / 1.08 }).clamp(0.45, 1.8);
        } else if hit(u.cat_bar_rect, lx, ly) {
            u.cat_scroll = (u.cat_scroll + dy / s).clamp(0.0, u.cat_max_scroll.max(0.0));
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
        // 若详情面板开着，把节点放在画布左侧可视中心
        let avail_w = if u.detail_open { (cw - 180.0).max(120.0) } else { cw };
        let cx = g.x + g.w * 0.5;
        let cy = g.y + g.h * 0.5;
        u.pan.0 = avail_w * 0.5 - cx * u.zoom;
        u.pan.1 = ch * 0.5 - cy * u.zoom;
        u.highlight_req = Some(qi);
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
            // 若该任务不在当前分类，取当前分类第一个节点居中
            let cat = with_ui(|u| u.selected_cat.clone());
            let in_cat = crate::quests_gen::QUESTS.get(qi).map(|q| match &cat {
                Some(c) => engine::category_of(q) == c.as_str(),
                None => true,
            }).unwrap_or(false);
            if in_cat {
                center_tree_on_node(qi);
            } else {
                let layout = layout_tree_in(crate::quests_gen::QUESTS, cat.as_deref());
                if let Some(first) = layout.nodes.first() {
                    center_tree_on_node(first.qi);
                } else {
                    with_ui(|u| u.pan = (0.0, 0.0));
                }
            }
        }
        None => with_ui(|u| u.pan = (0.0, 0.0)),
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
                    Some(i) => Some(format!("{}（{}）", quests[i].title, category_label(engine::category_of(&quests[i])))),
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
            // 节点树视图下直接把缺失前置居中并用金框高亮（跨分类则切到前置所在分类）
            if in_tree {
                if let Some(rqi) = first_missing_qi {
                    let cat = with_ui(|u| u.selected_cat.clone());
                    let cross = cat.as_deref().map(|c| engine::category_of(&quests[rqi]) != c).unwrap_or(false);
                    if cross {
                        with_ui(|u| u.selected_cat = Some(engine::category_of(&quests[rqi]).to_string()));
                    }
                    center_tree_on_node(rqi);
                    // 居中会覆写 highlight_req 为 rqi，此处正是我们要高亮的缺失前置节点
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

    fill_r(draw, [0.0, 0.0, sw, sh], 0xB80A0E18);

    // 面板尺寸：在手机上占满约 94% 宽、90% 高
    let pw = (sw * 0.94).clamp(260.0, 680.0).min(sw - 8.0);
    let ph = (sh * 0.90).clamp(190.0, 440.0).min(sh - 8.0);
    let px = (sw - pw) / 2.0;
    let py = (sh - ph) / 2.0;

    fill_r(draw, [px, py, pw, ph], COL_PANEL);
    border_r(draw, [px, py, pw, ph], COL_BORDER);
    fill_r(draw, [px, py, pw, 3.0], COL_ACCENT);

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

    let quests = crate::quests_gen::QUESTS;
    let total = quests.len();
    let done_count = st_ref.done_count(total);

    // ---- 顶栏（高 32） ----
    let close_w = 48.0f32;
    let close_rect = [px + pw - close_w - 10.0, py + 8.0, close_w, 26.0];
    draw_btn(draw, close_rect, "关闭", hit(close_rect, m[0], m[1]), false, COL_BTN_RED);

    let vt_w = 54.0f32;
    let view_tree_rect = [close_rect[0] - vt_w - 6.0, py + 8.0, vt_w, 26.0];
    let view_list_rect = [view_tree_rect[0] - vt_w - 6.0, py + 8.0, vt_w, 26.0];
    let is_tree = with_ui(|u| u.view_mode == ViewMode::Tree);
    draw_btn(draw, view_list_rect, "列表", !is_tree || hit(view_list_rect, m[0], m[1]), !is_tree, COL_BTN);
    draw_btn(draw, view_tree_rect, "节点树", is_tree || hit(view_tree_rect, m[0], m[1]), is_tree, COL_BTN);

    draw.text("任务核心", [px + 12.0, py + 13.0], COL_ACCENT, true);
    let count_txt = format!("已完成 {done_count}/{total}");
    let cx = view_list_rect[0] - draw.text_width(&count_txt) - 12.0;
    draw.text(&fit_text(draw, &count_txt, (view_list_rect[0] - px - 82.0).max(40.0)), [cx.max(px + 72.0), py + 14.0], COL_TEXT, false);

    // ---- 分类页签栏（高 30，按钮高 28 ≥ 24px） ----
    let cat_bar_y = py + 38.0;
    let cat_bar_h = 30.0f32;
    let tab_h = 28.0f32;
    let cats = engine::categories();
    let cat_scroll = with_ui(|u| u.cat_scroll);

    // 测量所有页签宽度
    let mut tab_specs: Vec<(Option<String>, String, f32)> = Vec::new();
    tab_specs.push((None, format!("全部 {done_count}/{total}"), 0.0));
    for c in &cats {
        let cdone = quests.iter().enumerate().filter(|(i, q)| engine::category_of(q) == c.as_str() && st_ref.is_done(*i)).count();
        let ctotal = quests.iter().filter(|q| engine::category_of(q) == c.as_str()).count();
        tab_specs.push((Some(c.clone()), format!("{} {cdone}/{ctotal}", category_label(c)), 0.0));
    }
    for item in &mut tab_specs {
        let w = draw.text_width(&item.1) + 18.0;
        item.2 = w.max(52.0);
    }
    let cat_bar_rect = [px + 10.0, cat_bar_y, pw - 20.0, cat_bar_h];

    // 有横向溢出时右侧预留 50px 给 `◀` `▶` 两个箭头（高 28px ≥ 24px），页签可视区不与其重叠
    let total_tabs_w = tab_specs.iter().map(|t| t.2 + 5.0).sum::<f32>();
    let initial_view_w = (cat_bar_rect[2] - 52.0).max(40.0);
    let has_cat_overflow = total_tabs_w - initial_view_w > 0.5;
    let effective_cat_view_w = if has_cat_overflow { initial_view_w } else { cat_bar_rect[2] };
    let cat_max_scroll_real = (total_tabs_w - effective_cat_view_w).max(0.0);
    let cat_scroll_clamped = cat_scroll.clamp(0.0, cat_max_scroll_real);

    let right_arrow_rect = if has_cat_overflow {
        [cat_bar_rect[0] + effective_cat_view_w + 26.0, cat_bar_y + 1.0, 24.0, 28.0]
    } else {
        [0.0; 4]
    };
    let left_arrow_rect = if has_cat_overflow {
        [cat_bar_rect[0] + effective_cat_view_w + 1.0, cat_bar_y + 1.0, 24.0, 28.0]
    } else {
        [0.0; 4]
    };

    with_ui(|u| {
        if !u.was_open {
            u.was_open = true;
        }
        u.scale = s;
        u.root_rect = [px, py, pw, ph];
        u.close_rect = close_rect;
        u.view_list_rect = view_list_rect;
        u.view_tree_rect = view_tree_rect;
        // cat_bar_rect 只包含页签可视裁剪区（不含右侧箭头），避免点到被裁掉的页签
        u.cat_bar_rect = [cat_bar_rect[0], cat_bar_rect[1], effective_cat_view_w, cat_bar_h];
        u.cat_left_rect = left_arrow_rect;
        u.cat_right_rect = right_arrow_rect;
        u.cat_max_scroll = cat_max_scroll_real;
        u.cat_scroll = cat_scroll_clamped;
        u.cat_tabs.clear();
        u.detail_req_rows.clear();
    });

    // 分类栏绘制（裁剪）
    fill_r(draw, [cat_bar_rect[0], cat_bar_rect[1] - 2.0, cat_bar_rect[2], cat_bar_h + 3.0], 0x55121824);
    let mut tab_rows: Vec<(Option<String>, [f32; 4])> = Vec::new();
    let _ = draw.with_scissor([cat_bar_rect[0], cat_bar_rect[1], effective_cat_view_w, cat_bar_rect[3]], &mut |d| {
        let mut x = cat_bar_rect[0] - cat_scroll_clamped;
        for (key, label, w) in &tab_specs {
            let r = [x, cat_bar_y + 1.0, *w, tab_h];
            tab_rows.push((key.clone(), r));
            x += *w + 5.0;
            if r[0] + r[2] < cat_bar_rect[0] || r[0] > cat_bar_rect[0] + effective_cat_view_w {
                continue;
            }
            let active = match (&key, &with_ui(|u| u.selected_cat.clone())) {
                (None, None) => true,
                (Some(a), Some(b)) => a == b,
                _ => false,
            };
            draw_btn(d, r, label, hit(r, m[0], m[1]) || active, active, COL_BTN);
        }
    });
    with_ui(|u| u.cat_tabs = tab_rows);

    if has_cat_overflow {
        draw_btn(draw, left_arrow_rect, "◀", hit(left_arrow_rect, m[0], m[1]), false, COL_BTN);
        draw_btn(draw, right_arrow_rect, "▶", hit(right_arrow_rect, m[0], m[1]), false, COL_BTN);
    }

    // ---- 回执横幅（高 22） ----
    let banner_y = cat_bar_y + cat_bar_h + 3.0;
    let banner_h = 22.0f32;
    let (banner_txt, banner_col, banner_bg) = if syncing {
        ("正在同步任务进度…若持续无数据请确认已进入世界".to_string(), COL_DIM, 0xCC202838)
    } else {
        match banner_now() {
            Some(b) => (b, COL_GREEN, 0xCC1B3528),
            None => {
                let tracked_title = engine::tracked_quest_index(st_ref)
                    .and_then(|i| quests.get(i))
                    .map(|q| q.title)
                    .unwrap_or("无（当前没有可追踪的未完成任务）");
                (format!("当前追踪：{tracked_title}  ·  K/Esc 关闭"), COL_CYAN, 0xCC182838)
            }
        }
    };
    fill_r(draw, [px + 10.0, banner_y, pw - 20.0, banner_h], banner_bg);
    draw.text(&fit_text(draw, &banner_txt, pw - 30.0), [px + 16.0, banner_y + 5.0], banner_col, false);

    // ---- 主视图区 ----
    let main_y = banner_y + banner_h + 5.0;
    let main_h = (py + ph - main_y - 8.0).max(40.0);
    let sel_cat = with_ui(|u| u.selected_cat.clone());

    match with_ui(|u| u.view_mode) {
        ViewMode::List => draw_list_view(draw, host, [px + 10.0, main_y, pw - 20.0, main_h], m, st_ref, sel_cat.as_deref()),
        ViewMode::Tree => draw_tree_view(draw, host, [px + 10.0, main_y, pw - 20.0, main_h], m, st_ref, sel_cat.as_deref()),
    }
}

fn draw_btn(draw: &mut dyn DrawContext, r: [f32; 4], label: &str, hovered_or_hl: bool, active: bool, base: u32) {
    let bg = if active { COL_BTN_ACTIVE } else if hovered_or_hl { COL_ROW_HOVER } else { base };
    fill_r(draw, r, bg);
    border_r(draw, r, if active { COL_ACCENT } else { COL_BORDER });
    let tw = draw.text_width(label).min(r[2] - 4.0);
    let tx = r[0] + (r[2] - tw).max(4.0) * 0.5;
    draw.text(&fit_text(draw, label, r[2] - 6.0), [tx, r[1] + (r[3] - 10.0).max(2.0) * 0.5], if active { COL_ACCENT } else { COL_TEXT }, false);
}

fn draw_list_view(
    draw: &mut dyn DrawContext,
    host: &dyn ClientHost,
    area: [f32; 4],
    m: [f32; 2],
    st: &PlayerQuestState,
    cat_filter: Option<&str>,
) {
    let row_h = 58.0f32;
    let row_gap = 6.0f32;
    let order = engine::list_order_for_category(st, cat_filter);
    let total_h = if order.is_empty() { 0.0 } else { order.len() as f32 * row_h + (order.len() - 1) as f32 * row_gap };
    let max_scroll = (total_h - area[3]).max(0.0);
    let scroll = with_ui(|u| {
        u.list_scroll = u.list_scroll.clamp(0.0, max_scroll);
        u.list_max_scroll = max_scroll;
        u.list_view_rect = area;
        u.rows.clear();
        u.detail_open = false;
        u.list_scroll
    });

    let mut rows_cache = Vec::new();
    let _ = draw.with_scissor(area, &mut |d| {
        let mut y = area[1] - scroll;
        for &qi in &order {
            let r = [area[0], y, area[2], row_h];
            y += row_h + row_gap;
            rows_cache.push((qi, r));
            if r[1] + r[3] < area[1] || r[1] > area[1] + area[3] {
                continue;
            }
            draw_list_row(host, d, r, qi, st, hit(r, m[0], m[1]));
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
}

fn draw_list_row(host: &dyn ClientHost, d: &mut dyn DrawContext, r: [f32; 4], qi: usize, st: &PlayerQuestState, hovered: bool) {
    let quests = crate::quests_gen::QUESTS;
    let q = &quests[qi];
    let status = engine::status_of(st, qi);
    let explicit_tracked = st.tracked_index() == Some(qi) && status != QuestStatus::Completed && status != QuestStatus::Locked;

    fill_r(d, r, if explicit_tracked { COL_ROW_TRACKED } else if hovered { COL_ROW_HOVER } else { COL_ROW });
    border_r(d, r, if explicit_tracked { COL_ACCENT } else { 0xFF313C52 });
    let sc = status_color(status);
    fill_r(d, [r[0], r[1], 3.0, r[3]], sc);

    let [x, y, w, _] = r;
    // 图标
    fill_r(d, [x + 8.0, y + 8.0, 32.0, 32.0], 0xFF141A26);
    let mut icon_ok = false;
    if let Some(ik) = item_key_of(host, q.icon) {
        icon_ok = d.item(ik, [x + 11.0, y + 11.0], 26.0);
    }
    if !icon_ok {
        d.text("?", [x + 20.0, y + 17.0], COL_DIM, false);
    }

    // 徽章 + priority 星标（右侧）
    let (badge, bcol) = status_badge_text(status, explicit_tracked);
    let bw = d.text_width(badge) + 12.0;
    let badge_r = [x + w - bw - 8.0, y + 7.0, bw, 18.0];
    fill_r(d, badge_r, 0x66000000);
    border_r(d, badge_r, bcol);
    d.text(badge, [badge_r[0] + 6.0, badge_r[1] + 4.0], bcol, false);

    let pri = pri_text(q.priority);
    let mut right_used = bw + 12.0;
    if !pri.is_empty() {
        let pw = d.text_width(&pri) + 4.0;
        d.text(&pri, [badge_r[0] - pw - 4.0, y + 11.0], COL_ACCENT, false);
        right_used += pw + 4.0;
    }

    let tx = x + 48.0;
    let tw_max = (w - 48.0 - right_used).max(60.0);
    let tcol = match status {
        QuestStatus::Locked => COL_LOCKED,
        QuestStatus::Completed => COL_GREEN,
        _ => COL_TEXT,
    };
    d.text(&fit_text(d, q.title, tw_max), [tx, y + 7.0], tcol, true);

    // 第二行：目标进度 或 前置缺失提示（含跨分类前置）
    let line2 = if status == QuestStatus::Locked {
        let missing: Vec<String> = q
            .requires
            .iter()
            .filter_map(|r| {
                let i = find_quest(quests, r)?;
                if st.is_done(i) { return None }
                let cat_tag = if engine::category_of(&quests[i]) != engine::category_of(q) {
                    format!("·{}", category_label(engine::category_of(&quests[i])))
                } else { String::new() };
                Some(format!("{}{}", quests[i].title, cat_tag))
            })
            .collect();
        if missing.is_empty() { format!("分类：{}", category_label(engine::category_of(q))) } else { format!("前置未满足：{}", missing.join("、")) }
    } else {
        q.objectives.iter().enumerate().map(|(oi, _)| objective_line_text(q, st, qi, oi)).collect::<Vec<_>>().join("  ")
    };
    d.text(&fit_text(d, &line2, tw_max), [tx, y + 24.0], if status == QuestStatus::Locked { COL_LOCKED } else { COL_TEXT }, false);

    // 进度条 + 奖励/分类提示
    let bar_w = (tw_max * 0.35).clamp(40.0, 120.0);
    let ratio = if status == QuestStatus::Completed { 1.0 } else {
        q.objectives.iter().enumerate().map(|(oi, o)| if o.count > 0 { st.current_of(qi, oi).min(o.count) as f32 / o.count as f32 } else { 1.0 }).sum::<f32>() / q.objectives.len().max(1) as f32
    };
    fill_r(d, [tx, y + 43.0, bar_w, 5.0], COL_BAR_BG);
    if ratio > 0.0 {
        fill_r(d, [tx, y + 43.0, bar_w * ratio, 5.0], sc);
    }
    let info_x = tx + bar_w + 8.0;
    let info_w = (x + w - info_x - 8.0).max(0.0);
    let info = format!("{} · {}", category_label(engine::category_of(q)), reward_text(q));
    d.text(&fit_text(d, &info, info_w), [info_x, y + 39.0], COL_DIM, false);
}

// ============================================================================
// 节点树视图
// ============================================================================

fn world_to_screen(origin: [f32; 2], pan: (f32, f32), zoom: f32, wx: f32, wy: f32) -> [f32; 2] {
    [origin[0] + pan.0 + wx * zoom, origin[1] + pan.1 + wy * zoom]
}

fn draw_orth_line(d: &mut dyn DrawContext, from: [f32; 2], to: [f32; 2], color: u32, thickness: f32, dashed: bool) {
    let t = thickness.max(1.0);
    // 前置在左，指向右侧目标：从 from 右边中点出发 → 中间 x → to 左边中点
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
    // 工具条高 28
    let bar_h = 28.0f32;
    let bw = 28.0f32;
    let tx0 = area[0];
    let ty0 = area[1];
    let tool_zoom_out = [tx0, ty0, bw, bar_h];
    let tool_zoom_reset = [tx0 + bw + 4.0, ty0, 48.0, bar_h];
    let tool_zoom_in = [tx0 + bw + 56.0, ty0, bw, bar_h];

    let z_btn = with_ui(|u| u.zoom);
    let tool_center = [tool_zoom_in[0] + bw + 10.0, ty0, 96.0, bar_h];
    let tool_reset = [tool_center[0] + 102.0, ty0, 62.0, bar_h];

    draw_btn(draw, tool_zoom_out, "−", hit(tool_zoom_out, m[0], m[1]), false, COL_BTN);
    draw_btn(draw, tool_zoom_reset, &format!("{}%", (z_btn * 100.0).round() as i32), hit(tool_zoom_reset, m[0], m[1]), false, COL_BTN);
    draw_btn(draw, tool_zoom_in, "+", hit(tool_zoom_in, m[0], m[1]), false, COL_BTN);
    draw_btn(draw, tool_center, "居中追踪/选中", hit(tool_center, m[0], m[1]), false, COL_BTN);
    draw_btn(draw, tool_reset, "重置视图", hit(tool_reset, m[0], m[1]), false, COL_BTN);

    // 提示文字（画布右上）
    let hint = if cat_filter.is_some() { "当前只显示该分类 · 拖动平移" } else { "拖动平移 · 点节点看详情" };
    draw.text(hint, [tool_reset[0] + tool_reset[2] + 10.0, ty0 + 9.0], COL_DIM, false);

    let canvas_rect = [area[0], area[1] + bar_h + 4.0, area[2], area[3] - bar_h - 4.0];

    let quests = crate::quests_gen::QUESTS;
    let layout = layout_tree_in(quests, cat_filter).with_status(st);
    let (pan, zoom) = with_ui(|u| {
        u.canvas_rect = canvas_rect;
        u.tool_zoom_out = tool_zoom_out;
        u.tool_zoom_reset = tool_zoom_reset;
        u.tool_zoom_in = tool_zoom_in;
        u.tool_center = tool_center;
        u.tool_reset = tool_reset;
        (u.pan, u.zoom)
    });

    // 背景网格点
    let origin = [canvas_rect[0], canvas_rect[1]];
    fill_r(draw, canvas_rect, 0xFF141B28);

    let mut drawn_nodes_rects: Vec<(usize, [f32; 4])> = Vec::new();
    let selected_qi = with_ui(|u| u.selected_node.filter(|&i| i < quests.len()));

    // 1) 连线（裁剪在画布内，且只画包围盒与画布相交的连线）
    let _ = draw.with_scissor(canvas_rect, &mut |d| {
        // 网格背景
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

        for e in &layout.edges {
            let Some(g_from) = layout.node(e.from_qi) else { continue };
            let Some(g_to) = layout.node(e.to_qi) else { continue };
            // 仅两端都在当前分类视图内时直接连到目标节点（跨分类前置在节点卡片与详情面板提示）
            let p0w = [g_from.x + g_from.w, g_from.y + g_from.h * 0.5];
            let p1w = [g_to.x, g_to.y + g_to.h * 0.5];
            let p0 = world_to_screen(origin, pan, zoom, p0w[0], p0w[1]);
            let p1 = world_to_screen(origin, pan, zoom, p1w[0], p1w[1]);
            let minx = p0[0].min(p1[0]);
            let maxx = p0[0].max(p1[0]);
            let miny = p0[1].min(p1[1]) - 60.0;
            let maxy = p0[1].max(p1[1]) + 60.0;
            let bbox = [minx, miny, (maxx - minx).max(1.0), (maxy - miny).max(1.0)];
            if !rects_overlap(bbox, canvas_rect) {
                continue;
            }
            let (col, th, dashed) = if e.satisfied {
                (0xDD6CE58B, 2.6f32 * zoom.sqrt(), false)
            } else {
                (0xAA56627A, 1.8f32, true)
            };
            draw_orth_line(d, p0, p1, col, th, dashed);
            // 箭头小方块
            d.fill([p1[0] - 3.0, p1[1] - 3.0, 6.0, 6.0], col);
        }

        // 2) 可见节点：先按屏幕矩形裁剪，只画可见的
        for n in layout.visible_nodes(pan, zoom, origin, canvas_rect) {
            let p = world_to_screen(origin, pan, zoom, n.x, n.y);
            let r = [p[0], p[1], n.w * zoom, n.h * zoom];
            drawn_nodes_rects.push((n.qi, r));
            draw_node_card(host, d, r, n.qi, st, zoom, selected_qi == Some(n.qi), cat_filter);
        }
    });

    // 高亮缺失前置节点（画粗金框 + 双层边框醒目提示）
    let hl = with_ui(|u| u.highlight_req);
    if let Some(hqi) = hl {
        if let Some((_, r)) = drawn_nodes_rects.iter().find(|(q, _)| *q == hqi) {
            border_r(draw, [r[0] - 2.0, r[1] - 2.0, r[2] + 4.0, r[3] + 4.0], COL_ACCENT);
            border_r(draw, [r[0] - 4.0, r[1] - 4.0, r[2] + 8.0, r[3] + 8.0], COL_ACCENT);
        }
    }

    with_ui(|u| {
        u.tree_nodes = drawn_nodes_rects;
        u.detail_open = selected_qi.is_some();
        u.detail_panel_rect = [0.0; 4];
        u.detail_track_rect = [0.0; 4];
        u.detail_close_rect = [0.0; 4];
        u.detail_req_rows.clear();
    });

    // 3) 详情面板（在画布右侧覆盖浮层，同样用 with_scissor 裁剪）
    if let Some(sel) = selected_qi {
        draw_detail_panel(draw, host, canvas_rect, m, sel, st);
    } else {
        // 未选中节点时在画布左上角提示总节点数/分类完成度
        let cat_nodes = layout.nodes.len();
        draw.text(
            &format!("共 {cat_nodes} 个节点 · 点卡片查看详情与追踪"),
            [canvas_rect[0] + 8.0, canvas_rect[1] + canvas_rect[3] - 18.0],
            COL_DIM,
            false,
        );
    }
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

    fill_r(d, r, if status == QuestStatus::Locked { 0xFF1A2030 } else { COL_ROW });
    border_r(d, r, if selected { COL_ACCENT } else { sc });
    fill_r(d, [r[0], r[1], 3.5 * zoom, r[3]], sc);

    // 图标尺寸随缩放
    let icon_sz = (26.0 * zoom).clamp(14.0, 36.0);
    if let Some(ik) = item_key_of(host, q.icon) {
        let _ = d.item(ik, [r[0] + 8.0 * zoom, r[1] + 8.0 * zoom], icon_sz);
    }

    // 文本用 text_scaled 随 zoom 缩放
    let fs = zoom.clamp(0.55, 1.4);
    let tx = r[0] + icon_sz + 14.0 * zoom;

    // 标题 + 状态徽章
    let badge = status_label_short(status);
    let bcol = sc;
    let badge_w = d.text_width(badge) * fs + 10.0 * zoom;
    let bx = r[0] + r[2] - badge_w - 6.0 * zoom;
    fill_r(d, [bx, r[1] + 6.0 * zoom, badge_w, 15.0 * zoom], 0x88000000);
    d.text_scaled(badge, [bx + 5.0 * zoom, r[1] + 9.0 * zoom], fs, bcol, false);

    let title_max = (bx - tx - 6.0).max(20.0);
    d.text_scaled(&fit_text_scaled(d, q.title, title_max, fs), [tx, r[1] + 10.0 * zoom], fs, if status == QuestStatus::Locked { COL_LOCKED } else { COL_TEXT }, true);

    // 进度
    let (cur, target) = primary_progress(q, st, qi);
    let prog = format!("{}/{}", cur, target);
    d.text_scaled(&prog, [tx, r[1] + 31.0 * zoom], fs, bcol, false);

    // priority 星标（右上角下侧）
    let pri = pri_text(q.priority);
    if !pri.is_empty() {
        let pw = d.text_width(&pri) * fs;
        d.text_scaled(&pri, [(r[0] + r[2] - pw - 8.0 * zoom).max(tx + 40.0), r[1] + 31.0 * zoom], fs, COL_ACCENT, false);
    }

    // 进度条
    let bar_x = r[0] + 8.0 * zoom;
    let bar_w = (r[2] - 16.0 * zoom).max(20.0);
    let by = r[1] + 52.0 * zoom;
    fill_r(d, [bar_x, by, bar_w, 5.0 * zoom], COL_BAR_BG);
    if target > 0 && status != QuestStatus::Locked {
        fill_r(d, [bar_x, by, bar_w * (cur.min(target) as f32 / target as f32), 5.0 * zoom], sc);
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
            format!("分类：{}", category_label(engine::category_of(q)))
        }
    } else {
        category_label(engine::category_of(q))
    };
    d.text_scaled(&fit_text_scaled(d, &bottom, r[2] - 16.0 * zoom, fs * 0.92), [bar_x, r[1] + 64.0 * zoom], fs * 0.92, COL_DIM, false);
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

fn draw_detail_panel(
    draw: &mut dyn DrawContext,
    host: &dyn ClientHost,
    canvas_rect: [f32; 4],
    m: [f32; 2],
    qi: usize,
    st: &PlayerQuestState,
) {
    let quests = crate::quests_gen::QUESTS;
    let q = &quests[qi];
    let status = engine::status_of(st, qi);
    let sc = status_color(status);

    let pw = 192.0f32.min(canvas_rect[2] * 0.58).max(150.0);
    let ph = (canvas_rect[3] - 12.0).max(90.0);
    let px = canvas_rect[0] + canvas_rect[2] - pw - 6.0;
    let py = canvas_rect[1] + 6.0;
    let panel_rect = [px, py, pw, ph];

    fill_r(draw, panel_rect, 0xFA101724);
    border_r(draw, panel_rect, sc);
    fill_r(draw, [px, py, pw, 3.0], sc);

    // 详情面板内部坐标与裁剪（注意裁剪必须包住底部按钮）
    let mut detail_req_rows = Vec::new();
    let track_rect;
    let close_rect;

    // 先预留按钮位置（底部）
    let close_r = [px + pw - 44.0 - 6.0, py + ph - 32.0, 44.0, 26.0];
    let track_w = (pw - 44.0 - 26.0).max(60.0);
    let track_r = [px + 6.0, py + ph - 32.0, track_w, 26.0];
    close_rect = close_r;
    track_rect = track_r;

    let _ = draw.with_scissor(panel_rect, &mut |d| {
        d.text(&fit_text(d, q.title, pw - 14.0), [px + 7.0, py + 8.0], if status == QuestStatus::Locked { COL_LOCKED } else { COL_TEXT }, true);
        let badge = format!("{} · {}", engine::status_label(status), category_label(engine::category_of(q)));
        d.text(&fit_text(d, &badge, pw - 14.0), [px + 7.0, py + 23.0], sc, false);
        let pri = pri_text(q.priority);
        if !pri.is_empty() {
            let pwidth = d.text_width(&pri);
            d.text(&pri, [px + pw - pwidth - 8.0, py + 23.0], COL_ACCENT, false);
        }

        let mut y = py + 39.0;
        let limit_y = py + ph - 36.0;
        for l in wrap_cn(d, q.desc, pw - 14.0, 3) {
            if y + 11.0 > limit_y {
                break;
            }
            d.text(&fit_text(d, &l, pw - 14.0), [px + 7.0, y], COL_DIM, false);
            y += 12.0;
        }
        y += 3.0;

        // 目标
        for (oi, _o) in q.objectives.iter().enumerate() {
            if y + 12.0 > limit_y {
                break;
            }
            let line = objective_line_text(q, st, qi, oi);
            d.text(&fit_text(d, &line, pw - 14.0), [px + 7.0, y], COL_TEXT, false);
            y += 13.0;
        }
        y += 3.0;

        // 前置列表（可点击跳转）
        if !q.requires.is_empty() && y + 12.0 <= limit_y {
            d.text("前置（点按跳转）：", [px + 7.0, y], COL_DIM, false);
            y += 13.0;
            for r in q.requires {
                if y + 18.0 > limit_y {
                    break;
                }
                let Some(rqi) = find_quest(quests, r) else { continue };
                let rq = &quests[rqi];
                let ok = st.is_done(rqi);
                let rcol = if ok { COL_GREEN } else { COL_LOCKED };
                let tag = if engine::category_of(rq) != engine::category_of(q) {
                    format!(" [{}]", category_label(engine::category_of(rq)))
                } else { String::new() };
                let rr = [px + 7.0, y, pw - 14.0, 17.0];
                detail_req_rows.push((rqi, rr));
                fill_r(d, rr, 0x44182030);
                let prefix = if ok { "✔ " } else { "✘ " };
                d.text(&fit_text(d, &format!("{prefix}{}{}", rq.title, tag), pw - 20.0), [px + 10.0, y + 3.0], rcol, false);
                y += 19.0;
            }
        }
        if y + 12.0 <= limit_y {
            let rw = format!("奖励：{}", reward_text(q));
            d.text(&fit_text(d, &rw, pw - 14.0), [px + 7.0, y], COL_ACCENT, false);
        }
    });

    // 追踪按钮与关闭按钮
    let can_track = matches!(status, QuestStatus::Unlocked | QuestStatus::Active);
    let track_label = match status {
        QuestStatus::Completed => "已完成",
        QuestStatus::Locked => "缺前置（点我看原因）",
        _ => {
            if st.tracked_index() == Some(qi) { "正在追踪" } else { "追踪此任务" }
        }
    };
    draw_btn(
        draw,
        track_rect,
        track_label,
        hit(track_rect, m[0], m[1]) || (can_track && st.tracked_index() == Some(qi)),
        can_track && st.tracked_index() == Some(qi),
        if can_track { COL_BTN } else { 0xFF2A2F3A },
    );
    draw_btn(draw, close_rect, "关闭", hit(close_rect, m[0], m[1]), false, COL_BTN_RED);
    let _ = host;

    with_ui(|u| {
        u.detail_panel_rect = panel_rect;
        u.detail_track_rect = track_rect;
        u.detail_close_rect = close_rect;
        u.detail_req_rows = detail_req_rows;
    });
}
