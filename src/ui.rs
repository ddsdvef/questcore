//! Phase 2 触屏任务书 UI：顶部章节页签 + 左侧可滚动任务列表 + 右侧详情/按钮。
//!
//! 铁律：
//! - 客户端只读服务端同步的 `QuestProgress`（含服务端下发的 `synced_view` 状态/进度），
//!   绝不本地推导解锁/完成/可领取状态，绝不修改进度附件。
//! - 追踪 / 取消追踪 / 领奖动作只生成命令字符串进入 `lib.rs` 的命令队列，由 `client_tick_pre` 统一发送。
//! - 绘制矩形与命中测试共用同一套 `Layout` 纯函数几何，保证大字模式 / 任意窗口尺寸下点击位置精确。
//! - 触摸手势：按下只记录候选；拖动或滚轮累计位移 ≥7px 取消本次点按；
//!   松开时位移 <7px 且仍落在原目标（列表行还须仍在列表可视裁剪区内）才触发。
//! - 不依赖 K 键：提供两个屏幕内可触摸「关闭」按钮（顶栏 + 底栏右下角，均避开手机原生右上角 Back 区），Esc 仍可关。

use std::sync::{Mutex, OnceLock};

use mod_api::{ClientHost, DrawContext, Identifier};

use crate::progress::{QuestProgress, QuestStatus, status_from_code};
use crate::quest_def::{ObjType, QuestCatalog, Reward, catalog};

pub const DRAG_THRESHOLD: f32 = 7.0;
pub const BANNER_TICKS: u32 = 50; // 20 tick/s -> 50 tick = 2.5 秒

const COL_BACKDROP: u32 = 0xC80A0D14;
const COL_PANEL: u32 = 0xF0181D28;
const COL_PANEL_EDGE: u32 = 0xFF3A4358;
const COL_ACCENT: u32 = 0xFFE0B84C;
const COL_TEXT: u32 = 0xFFF2F4F8;
const COL_MUTED: u32 = 0xFFAAB2C0;
const COL_DIM: u32 = 0xFF778090;
const COL_TAB: u32 = 0xFF262E3E;
const COL_TAB_ACTIVE: u32 = 0xFF3E4B32;
const COL_ROW: u32 = 0xFF212838;
const COL_ROW_SEL: u32 = 0xFF2E3B55;
const COL_BTN: u32 = 0xFF2C3750;
const COL_BTN_GOLD: u32 = 0xFF6E5622;
const COL_BTN_GREEN: u32 = 0xFF2B5A38;
const COL_BTN_DISABLED: u32 = 0xFF2A2F3A;
const COL_TRACK: u32 = 0xFF141820;
const COL_THUMB: u32 = 0xFF8894AA;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitTarget {
    Close,
    CloseBottom,
    Tab(usize),
    Row(usize),
    Track(usize),
    Untrack,
    Claim(usize),
}

#[derive(Clone, Debug)]
pub struct TabRect {
    pub chapter_idx: usize,
    pub rect: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct RowRect {
    pub qi: usize,
    pub rect: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub ts: f32,
    pub row_h: f32,
    pub selected_qi: usize,
    pub panel: [f32; 4],
    pub close_hdr: [f32; 4],
    pub tabs_bar: [f32; 4],
    pub tabs: Vec<TabRect>,
    pub list_view: [f32; 4],
    pub list_inner: [f32; 4],
    pub rows: Vec<RowRect>,
    pub max_scroll: f32,
    pub detail: [f32; 4],
    pub track_btn: [f32; 4],
    pub untrack_btn: [f32; 4],
    pub claim_btn: [f32; 4],
    pub close_bottom: [f32; 4],
    pub banner: [f32; 4],
}

pub fn chapter_quest_indices(cat: &QuestCatalog, chapter_idx: usize) -> Vec<usize> {
    let Some(ch) = cat.chapters.get(chapter_idx) else {
        return Vec::new();
    };
    cat.quests
        .iter()
        .enumerate()
        .filter(|(_, q)| &q.chapter == ch)
        .map(|(i, _)| i)
        .collect()
}

fn intersects_vert(inner_y: f32, inner_h: f32, y: f32, h: f32) -> bool {
    y + h > inner_y && y < inner_y + inner_h
}

pub fn compute_layout(
    sw: f32,
    sh: f32,
    big: bool,
    cat: &QuestCatalog,
    chapter_idx: usize,
    selected_qi: usize,
    scroll_y: f32,
) -> Layout {
    let ts = if big { 1.22 } else { 1.0 };
    let row_h = if big { 34.0 } else { 26.0 };
    let tab_h = if big { 32.0 } else { 26.0 };
    let hdr_h = if big { 34.0 } else { 28.0 };
    let bot_h = if big { 42.0 } else { 34.0 };

    // 避开手机顶部原生触控 HUD（左上 H/... 与右上 Back）
    let top_pad = 34.0;
    let pw = (sw - 16.0).clamp(200.0, 460.0).min((sw - 12.0).max(120.0));
    let ph = (sh - top_pad - 8.0).max(120.0);
    let px = ((sw - pw) * 0.5).max(4.0);
    let py = top_pad;
    let panel = [px, py, pw, ph];

    let close_w = if big { 72.0 } else { 62.0 };
    let close_right = (px + pw - 8.0).min(sw - 64.0);
    let close_hdr = [close_right - close_w, py + 4.0, close_w, hdr_h - 8.0];

    let tabs_bar = [px + 6.0, py + hdr_h + 2.0, (pw - 12.0).max(40.0), tab_h];
    let total_tabs = cat.chapters.len();
    let mut tabs = Vec::new();
    if total_tabs > 0 {
        let max_show = 4usize.min(total_tabs);
        let cur = chapter_idx.min(total_tabs - 1);
        let start = if total_tabs <= max_show {
            0
        } else {
            let half = max_show / 2;
            cur.saturating_sub(half).min(total_tabs - max_show)
        };
        let tw = (tabs_bar[2] - (max_show as f32 - 1.0) * 4.0) / max_show as f32;
        for k in 0..max_show {
            let ci = start + k;
            let tx = tabs_bar[0] + k as f32 * (tw + 4.0);
            tabs.push(TabRect { chapter_idx: ci, rect: [tx, tabs_bar[1], tw, tab_h] });
        }
    }

    let body_top = tabs_bar[1] + tab_h + 6.0;
    let body_h = (py + ph - bot_h - 4.0 - body_top).max(30.0);

    let left_w = (pw * 0.36).clamp(112.0, 168.0).min(pw * 0.48);
    let list_pane_x = px + 6.0;
    let list_view = [list_pane_x, body_top, left_w, body_h];
    let list_inner = [list_pane_x + 2.0, body_top + 2.0, (left_w - 10.0).max(20.0), (body_h - 4.0).max(20.0)];

    let q_indices = chapter_quest_indices(cat, chapter_idx);
    let content_h = q_indices.len() as f32 * row_h;
    let max_scroll = (content_h - list_inner[3]).max(0.0);
    let sc = scroll_y.clamp(0.0, max_scroll);

    let rows = q_indices
        .iter()
        .enumerate()
        .map(|(i, &qi)| {
            let ry = list_inner[1] + i as f32 * row_h - sc;
            RowRect { qi, rect: [list_inner[0], ry, list_inner[2], row_h - 2.0] }
        })
        .collect();

    let detail_x = list_pane_x + left_w + 6.0;
    let detail_w = (px + pw - 6.0 - detail_x).max(60.0);
    let detail = [detail_x, body_top, detail_w, body_h];

    let btn_gap = 6.0;
    let btn_h = if big { 32.0 } else { 26.0 };
    let btn_w = ((detail_w - btn_gap) * 0.5).max(28.0);
    let btn_y = py + ph - bot_h - 4.0 - btn_h - 4.0;
    let track_btn = [detail_x, btn_y, btn_w, btn_h];
    let claim_btn = [detail_x + btn_w + btn_gap, btn_y, (detail_w - btn_w - btn_gap).max(28.0), btn_h];
    let untrack_w = (detail_w * 0.5).min(120.0);
    let untrack_btn = [detail_x + detail_w - untrack_w, btn_y - btn_h * 0.62 - 4.0, untrack_w, btn_h * 0.62];

    let bc_w = 92.0;
    let bc_right = (px + pw - 6.0).min(sw - 64.0);
    let close_bottom = [bc_right - bc_w, py + ph - bot_h + 3.0, bc_w, bot_h - 7.0];

    let bw = (sw - 136.0).clamp(140.0, 380.0).min((sw - 12.0).max(100.0));
    let bx = ((sw - bw) * 0.5).max(6.0);
    let banner = [bx, 3.0, bw, 28.0];

    Layout {
        ts, row_h, selected_qi, panel, close_hdr, tabs_bar, tabs,
        list_view, list_inner, rows, max_scroll, detail,
        track_btn, untrack_btn, claim_btn, close_bottom, banner,
    }
}

fn in_rect(r: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[0] <= r[0] + r[2] && p[1] >= r[1] && p[1] <= r[1] + r[3]
}

pub fn hit_test(l: &Layout, p: [f32; 2]) -> Option<HitTarget> {
    if in_rect(l.close_hdr, p) {
        return Some(HitTarget::Close);
    }
    if in_rect(l.close_bottom, p) {
        return Some(HitTarget::CloseBottom);
    }
    for t in &l.tabs {
        if in_rect(t.rect, p) {
            return Some(HitTarget::Tab(t.chapter_idx));
        }
    }
    if in_rect(l.list_inner, p) {
        for r in &l.rows {
            if intersects_vert(l.list_inner[1], l.list_inner[3], r.rect[1], r.rect[3]) && in_rect(r.rect, p) {
                return Some(HitTarget::Row(r.qi));
            }
        }
    }
    if in_rect(l.track_btn, p) {
        return Some(HitTarget::Track(l.selected_qi));
    }
    if in_rect(l.claim_btn, p) {
        return Some(HitTarget::Claim(l.selected_qi));
    }
    if in_rect(l.untrack_btn, p) {
        return Some(HitTarget::Untrack);
    }
    None
}

// ============================================================================
// 纯手势状态机（与 hook 解耦，便于单元测试完整模拟 press/drag/scroll/release）
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiEffect {
    RequestClose,
    RawCommand(String),
}

#[derive(Clone, Debug)]
pub struct DownCandidate {
    pub target: Option<HitTarget>,
    pub start_mouse: [f32; 2],
    pub max_disp: f32,
    pub cancelled: bool,
    pub in_list: bool,
}

#[derive(Clone, Debug)]
pub struct Banner {
    pub text: String,
    pub until_tick: u32,
    pub success: bool,
}

#[derive(Clone, Debug)]
pub struct UiState {
    pub chapter_idx: usize,
    pub selected_qi: usize,
    pub scroll_y: f32,
    pub down: Option<DownCandidate>,
    pub last_size: [f32; 2],
    pub banner: Option<Banner>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            chapter_idx: 0,
            selected_qi: 0,
            scroll_y: 0.0,
            down: None,
            last_size: [320.0, 240.0],
            banner: None,
        }
    }
}

impl UiState {
    pub fn banner_tick(&self, now: u32) -> Option<&Banner> {
        self.banner.as_ref().filter(|b| now < b.until_tick)
    }

    pub fn push_banner(&mut self, text: impl Into<String>, success: bool, now: u32) {
        self.banner = Some(Banner { text: text.into(), until_tick: now.saturating_add(BANNER_TICKS), success });
    }

    pub fn sync_catalog_defaults(&mut self, cat: &QuestCatalog) {
        if cat.chapters.is_empty() {
            self.chapter_idx = 0;
        } else if self.chapter_idx >= cat.chapters.len() {
            self.chapter_idx = cat.chapters.len() - 1;
        }
        let inds = chapter_quest_indices(cat, self.chapter_idx);
        if !inds.contains(&self.selected_qi) {
            self.selected_qi = inds.first().copied().unwrap_or(0);
        }
        self.scroll_y = self.scroll_y.max(0.0);
    }

    pub fn layout(&self, cat: &QuestCatalog, big: bool) -> Layout {
        compute_layout(self.last_size[0], self.last_size[1], big, cat, self.chapter_idx, self.selected_qi, self.scroll_y)
    }

    pub fn on_press(&mut self, cat: &QuestCatalog, big: bool, mouse: [f32; 2]) -> bool {
        let l = self.layout(cat, big);
        let target = hit_test(&l, mouse);
        let in_list = in_rect(l.list_inner, mouse);
        self.down = Some(DownCandidate {
            target,
            start_mouse: mouse,
            max_disp: 0.0,
            cancelled: false,
            in_list,
        });
        true
    }

    pub fn on_drag(&mut self, cat: &QuestCatalog, big: bool, mouse: [f32; 2], delta: [f32; 2], sens: f32) -> bool {
        let l = self.layout(cat, big);
        if let Some(down) = &mut self.down {
            let disp = (mouse[0] - down.start_mouse[0]).hypot(mouse[1] - down.start_mouse[1]);
            down.max_disp = down.max_disp.max(disp);
            if down.max_disp >= DRAG_THRESHOLD {
                down.cancelled = true;
            }
        }
        let in_list = self.down.as_ref().map(|d| d.in_list).unwrap_or(false) || in_rect(l.list_inner, mouse);
        if in_list && delta[1].abs() > f32::EPSILON {
            self.scroll_y = (self.scroll_y - delta[1] * sens).clamp(0.0, l.max_scroll);
        }
        true
    }

    pub fn on_scroll(&mut self, cat: &QuestCatalog, big: bool, mouse: [f32; 2], scroll: [f64; 2], sens: f32) -> bool {
        let l = self.layout(cat, big);
        // SDK widgets_scroll_panel 同款约定 `scroll_by(-scroll[1] * step)`：
        // scroll[1] > 0（滚轮上推/手指上滑）-> scroll_y 减小（向列表顶翻）；
        // scroll[1] < 0（手指下推）-> scroll_y 增大（向列表底翻）。
        let step = 18.0_f32 * sens;
        if let Some(down) = &mut self.down {
            down.max_disp = down.max_disp.max(DRAG_THRESHOLD);
            down.cancelled = true;
        }
        let in_list = self.down.as_ref().map(|d| d.in_list).unwrap_or(false) || in_rect(l.list_view, mouse);
        if in_list {
            let delta = -(scroll[1] as f32) * step;
            if delta.abs() > f32::EPSILON {
                self.scroll_y = (self.scroll_y + delta).clamp(0.0, l.max_scroll);
            }
        }
        true
    }

    pub fn on_release(&mut self, cat: &QuestCatalog, big: bool, mouse: [f32; 2], now: u32) -> (bool, Option<UiEffect>) {
        let l = self.layout(cat, big);
        let Some(down) = self.down.take() else { return (true, None) };
        let disp = (mouse[0] - down.start_mouse[0]).hypot(mouse[1] - down.start_mouse[1]);
        let hit = hit_test(&l, mouse);
        if down.cancelled || down.max_disp >= DRAG_THRESHOLD || disp >= DRAG_THRESHOLD || hit != down.target {
            return (true, None);
        }
        let Some(target) = hit else { return (true, None) };
        match target {
            HitTarget::Close | HitTarget::CloseBottom => (true, Some(UiEffect::RequestClose)),
            HitTarget::Tab(ci) => {
                self.chapter_idx = ci;
                self.scroll_y = 0.0;
                let inds = chapter_quest_indices(cat, ci);
                self.selected_qi = inds.first().copied().unwrap_or(0);
                let name = cat.chapters.get(ci).cloned().unwrap_or_default();
                self.push_banner(format!("已切换到章节：{name}"), true, now);
                (true, None)
            }
            HitTarget::Row(qi) => {
                self.selected_qi = qi;
                (true, None)
            }
            HitTarget::Track(qi) => {
                let qid = cat.quests.get(qi).map(|q| q.id.clone()).unwrap_or_default();
                let title = cat.quests.get(qi).map(|q| q.title.clone()).unwrap_or_default();
                self.push_banner(format!("正在请求追踪：{title}…"), true, now);
                (true, Some(UiEffect::RawCommand(format!("/quest track {qid}"))))
            }
            HitTarget::Claim(qi) => {
                let qid = cat.quests.get(qi).map(|q| q.id.clone()).unwrap_or_default();
                let title = cat.quests.get(qi).map(|q| q.title.clone()).unwrap_or_default();
                self.push_banner(format!("正在请求领取：{title}…"), true, now);
                (true, Some(UiEffect::RawCommand(format!("/quest claim {qid}"))))
            }
            HitTarget::Untrack => {
                self.push_banner("正在请求取消追踪…".to_string(), true, now);
                (true, Some(UiEffect::RawCommand("/quest untrack".to_string())))
            }
        }
    }
}

static UI_STATE: OnceLock<Mutex<UiState>> = OnceLock::new();

pub fn ui_state() -> &'static Mutex<UiState> {
    UI_STATE.get_or_init(|| Mutex::new(UiState::default()))
}

pub fn show_server_banner(text: &str, now: u32) {
    let success = text.contains("已领取") || text.contains("正在追踪") || text.contains("已取消追踪") || text.contains("目标达成");
    let clean = clean_message(text);
    if let Ok(mut st) = ui_state().lock() {
        st.push_banner(clean, success, now);
    }
}

pub fn clear_transient_on_open() {
    if let Ok(mut st) = ui_state().lock() {
        st.down = None;
        st.banner = None;
        st.sync_catalog_defaults(catalog());
    }
}

fn clean_message(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '§' {
            let _ = chars.next();
            continue;
        }
        out.push(c);
    }
    let s = out.trim();
    if let Some(rest) = s.strip_prefix("[任务]") {
        format!("[任务] {}", rest.trim())
    } else {
        s.to_string()
    }
}

fn fit_scaled(measure: &dyn DrawContext, text: &str, max_w: f32, ts: f32) -> String {
    if measure.text_width(text) * ts <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let cand: String = chars[..mid].iter().collect::<String>() + "..";
        if measure.text_width(&cand) * ts <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>() + ".."
}

fn wrap_scaled(measure: &dyn DrawContext, text: &str, max_w: f32, ts: f32, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        if para.trim().is_empty() {
            continue;
        }
        let mut cur = String::new();
        for ch in para.chars() {
            let mut test = cur.clone();
            test.push(ch);
            if !cur.is_empty() && measure.text_width(&test) * ts > max_w {
                lines.push(cur);
                cur = ch.to_string();
                if lines.len() >= max_lines {
                    let last = lines.len() - 1;
                    lines[last] = fit_scaled(measure, &lines[last], max_w, ts);
                    return lines;
                }
            } else {
                cur = test;
            }
        }
        if !cur.is_empty() && lines.len() < max_lines {
            lines.push(cur);
        }
        if lines.len() >= max_lines {
            break;
        }
    }
    lines
}

fn status_color(s: QuestStatus) -> u32 {
    match s {
        QuestStatus::Locked => COL_DIM,
        QuestStatus::InProgress => COL_TEXT,
        QuestStatus::ReadyToClaim => 0xFFFFD866,
        QuestStatus::Completed => 0xFF7CE38B,
    }
}

fn obj_type_name(kind: ObjType) -> &'static str {
    match kind {
        ObjType::Craft => "合成",
        ObjType::Break => "破坏",
        ObjType::Kill => "击杀",
    }
}

fn draw_panel(d: &mut dyn DrawContext, r: [f32; 4], fill: u32, border: u32) {
    d.fill([r[0] - 1.0, r[1] - 1.0, r[2] + 2.0, r[3] + 2.0], border);
    d.fill(r, fill);
}

pub fn draw_screen(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2], st: Option<&QuestProgress>) {
    let [sw, sh] = d.size();
    let big = crate::setting_bool(&crate::SET_BIG_TEXT, host, false);
    let cat = catalog();

    let mut st_ui = match ui_state().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    st_ui.last_size = [sw, sh];
    st_ui.sync_catalog_defaults(cat);
    let l = st_ui.layout(cat, big);
    let cur_chapter = st_ui.chapter_idx;
    let selected_qi = st_ui.selected_qi;
    let banner_clone = st_ui.banner_tick(crate::CLIENT_TICK.load(std::sync::atomic::Ordering::Relaxed)).cloned();
    let down_target = st_ui.down.as_ref().and_then(|d| d.target);
    drop(st_ui);

    d.fill([0.0, 0.0, sw, sh], COL_BACKDROP);
    draw_panel(d, l.panel, COL_PANEL, COL_PANEL_EDGE);

    // 顶栏
    let title_max_w = (l.close_hdr[0] - l.panel[0] - 20.0).max(40.0);
    let title_txt = fit_scaled(d, "任务书 QuestCore", title_max_w, l.ts);
    d.text_scaled(&title_txt, [l.panel[0] + 10.0, l.panel[1] + (l.close_hdr[3] - 9.0 * l.ts) * 0.5 + 3.0], l.ts, COL_ACCENT, true);

    let close_hover = mouse_in(mouse, l.close_hdr);
    draw_panel(d, l.close_hdr, if close_hover { COL_BTN_GOLD } else { COL_BTN }, COL_PANEL_EDGE);
    draw_centered_text(d, l.close_hdr, "关闭", l.ts, COL_TEXT);

    // 章节页签
    draw_panel(d, l.tabs_bar, COL_TRACK, COL_PANEL_EDGE);
    for t in &l.tabs {
        let active = t.chapter_idx == cur_chapter;
        let fill = if active { COL_TAB_ACTIVE } else { COL_TAB };
        let edge = if active { COL_ACCENT } else { COL_PANEL_EDGE };
        draw_panel(d, t.rect, fill, edge);
        let name = cat.chapters.get(t.chapter_idx).map(String::as_str).unwrap_or("章节");
        draw_centered_text(d, t.rect, name, l.ts * 0.92, if active { COL_ACCENT } else { COL_TEXT });
    }

    // 左侧列表（裁剪 + 滚动）
    draw_panel(d, l.list_view, COL_TRACK, COL_PANEL_EDGE);
    let list_inner = l.list_inner;
    let ts = l.ts;
    let row_h = l.row_h;
    let rows_clone: Vec<RowRect> = l.rows.clone();
    let _ = d.with_scissor(list_inner, &mut |ld: &mut dyn DrawContext| {
        for r in &rows_clone {
            if !intersects_vert(list_inner[1], list_inner[3], r.rect[1], r.rect[3]) {
                continue;
            }
            let Some(q) = cat.quests.get(r.qi) else { continue };
            let is_sel = r.qi == selected_qi;
            let fill = if is_sel { COL_ROW_SEL } else { COL_ROW };
            ld.fill(r.rect, fill);
            if is_sel {
                ld.fill([r.rect[0], r.rect[1], 2.0, r.rect[3]], COL_ACCENT);
            }
            let (sc, cur) = server_view_of(st, &q.id);
            let status = status_from_code(sc);
            let col = status_color(status);
            let line1 = fit_scaled(ld, &q.title, r.rect[2] - 10.0, ts);
            let y0 = r.rect[1] + if row_h > 28.0 { 4.0 } else { 3.0 };
            ld.text_scaled(&line1, [r.rect[0] + 6.0, y0], ts * 0.92, if status == QuestStatus::Locked { COL_MUTED } else { COL_TEXT }, false);
            let sub = if status == QuestStatus::Locked {
                format!("未解锁 · 0/{} [{}]", q.objective.count, status_short(status))
            } else {
                format!("{cur}/{} [{}]", q.objective.count, status_short(status))
            };
            ld.text_scaled(&sub, [r.rect[0] + 6.0, r.rect[1] + row_h - 10.5 * ts], ts * 0.78, col, false);
        }
    });

    if l.max_scroll > 0.5 {
        let track = [l.list_view[0] + l.list_view[2] - 5.0, l.list_inner[1], 3.0, l.list_inner[3]];
        d.fill(track, 0xFF262E3E);
        let content_h = rows_clone.len() as f32 * row_h;
        let frac = (track[3] / content_h).clamp(0.12, 1.0);
        let thumb_h = track[3] * frac;
        let travel = (track[3] - thumb_h).max(0.0);
        let ty = track[1] + travel * l_scroll_frac(&l).clamp(0.0, 1.0);
        d.fill([track[0], ty, track[2], thumb_h], COL_THUMB);
    }

    // 右侧详情
    draw_panel(d, l.detail, COL_TRACK, COL_PANEL_EDGE);
    let drect = l.detail;
    let pad = 7.0;
    let dx = drect[0] + pad;
    let dmax_w = (drect[2] - pad * 2.0 - 8.0).max(30.0);

    if let Some(q) = cat.quests.get(selected_qi) {
        let (sc, cur) = server_view_of(st, &q.id);
        let status = status_from_code(sc);
        let mut y = drect[1] + 6.0;
        let title = fit_scaled(d, &q.title, dmax_w, l.ts);
        d.text_scaled(&title, [dx, y], l.ts * 1.05, if status == QuestStatus::Locked { COL_MUTED } else { COL_ACCENT }, true);
        y += 16.0 * l.ts;

        let st_badge = format!("状态：{}   进度：{}/{}   类型：{}", status.label(), cur, q.objective.count, obj_type_name(q.objective.kind));
        let st_fit = fit_scaled(d, &st_badge, dmax_w, l.ts);
        d.text_scaled(&st_fit, [dx, y], l.ts * 0.9, status_color(status), false);
        y += 14.0 * l.ts;

        let target_line = fit_scaled(d, &format!("目标：{}", q.objective.target), dmax_w, l.ts);
        d.text_scaled(&target_line, [dx, y], l.ts * 0.85, COL_MUTED, false);
        y += 14.0 * l.ts;

        let action_top = l.untrack_btn[1];
        let avail_for_desc = (action_top - y - 46.0 * l.ts).max(0.0);
        let line_step = 13.0 * l.ts;
        let max_desc_lines = ((avail_for_desc / line_step) as usize).min(4).max(1);
        for line in wrap_scaled(d, &q.description, dmax_w, l.ts * 0.88, max_desc_lines) {
            if y + line_step > action_top - 34.0 * l.ts {
                break;
            }
            d.text_scaled(&line, [dx, y], l.ts * 0.88, COL_TEXT, false);
            y += line_step;
        }

        y += 2.0;
        if !q.prerequisites.is_empty() && y + line_step <= action_top - 2.0 {
            let pre_label = "前置:".to_string();
            d.text_scaled(&pre_label, [dx, y], l.ts * 0.85, COL_MUTED, false);
            let mut px = dx + d.text_width(&pre_label) * l.ts * 0.85 + 4.0;
            for pid in &q.prerequisites {
                let ptitle = cat.find(pid).map(|pi| cat.quests[pi].title.clone()).unwrap_or_else(|| pid.clone());
                let done_ok = st.map(|s| s.completed.contains(pid)).unwrap_or(false);
                let mark = if done_ok { "[✓] " } else { "[✗] " };
                let seg = format!("{mark}{ptitle}");
                if px > dx + 10.0 && px + d.text_width(&seg) * l.ts * 0.85 > drect[0] + drect[2] - 8.0 {
                    break;
                }
                let avail = (drect[0] + drect[2] - 8.0 - px).max(20.0);
                let seg_fit = fit_scaled(d, &seg, avail, l.ts * 0.85);
                d.text_scaled(&seg_fit, [px, y], l.ts * 0.85, if done_ok { 0xFF7CE38B } else { 0xFFFF8A80 }, false);
                px += d.text_width(&seg_fit) * l.ts * 0.85 + 6.0;
            }
        }

        let reward_line = match &q.reward {
            Reward::Item { item, count } => format!("奖励：{item} x{count}"),
            Reward::Xp { count } => format!("奖励：经验值 +{count}"),
        };
        let reward_max_w = (l.untrack_btn[0] - dx - 8.0).max(30.0);
        let mut drew_icon = false;
        if let Reward::Item { item, .. } = &q.reward {
            if let Ok(id) = Identifier::parse(item) {
                if let Some(ik) = host.item_key(&id) {
                    let icon_sz = 14.0 * l.ts;
                    let iy = l.untrack_btn[1] + (l.untrack_btn[3] - icon_sz) * 0.5;
                    drew_icon = d.item(ik, [dx, iy], icon_sz);
                    if drew_icon {
                        let txt = fit_scaled(d, &reward_line, reward_max_w - icon_sz - 3.0, l.ts);
                        d.text_scaled(&txt, [dx + icon_sz + 3.0, l.untrack_btn[1] + (l.untrack_btn[3] - 9.0 * l.ts) * 0.5], l.ts * 0.85, COL_ACCENT, false);
                    }
                }
            }
        }
        if !drew_icon {
            draw_reward_text(d, &reward_line, dx, l.untrack_btn, reward_max_w, l.ts);
        }
    } else {
        d.text_scaled("本章节暂无任务", [dx, drect[1] + 10.0], l.ts, COL_MUTED, false);
    }

    let sel_is_tracked = cat.quests.get(selected_qi).and_then(|q| {
        st.and_then(|s| s.tracked_id.as_deref()).map(|t| t == q.id)
    }).unwrap_or(false);
    let sel_status = cat.quests.get(selected_qi).map(|q| status_from_code(server_view_of(st, &q.id).0)).unwrap_or(QuestStatus::Locked);

    let track_fill = if sel_is_tracked { COL_BTN_GREEN } else { COL_BTN };
    draw_panel(d, l.track_btn, track_fill, COL_PANEL_EDGE);
    let track_label = if sel_is_tracked { "正在追踪" } else { "设为追踪" };
    draw_centered_text(d, l.track_btn, track_label, l.ts, COL_TEXT);

    let claim_fill = match sel_status {
        QuestStatus::ReadyToClaim => COL_BTN_GOLD,
        QuestStatus::Completed => COL_BTN_DISABLED,
        _ => COL_BTN,
    };
    let claim_edge = if sel_status == QuestStatus::ReadyToClaim { 0xFFFFD866 } else { COL_PANEL_EDGE };
    draw_panel(d, l.claim_btn, claim_fill, claim_edge);
    draw_centered_text(d, l.claim_btn, "领取奖励", l.ts, if sel_status == QuestStatus::Locked { COL_MUTED } else { COL_TEXT });

    draw_panel(d, l.untrack_btn, if mouse_in(mouse, l.untrack_btn) { COL_BTN } else { COL_TAB }, COL_PANEL_EDGE);
    draw_centered_text(d, l.untrack_btn, "取消追踪", l.ts * 0.85, COL_MUTED);

    // 底栏
    let bottom_y = l.close_bottom[1] + (l.close_bottom[3] - 9.0 * l.ts) * 0.5;
    let done_cnt = st.map(|s| s.completed.len()).unwrap_or(0);
    let track_label = st
        .and_then(|s| s.tracked_id.as_deref())
        .and_then(|tid| cat.find(tid))
        .map(|qi| cat.quests[qi].title.as_str())
        .unwrap_or("无");
    let sum_max = (l.close_bottom[0] - l.panel[0] - 20.0).max(30.0);
    let sum_txt = fit_scaled(d, &format!("总进度 {done_cnt}/{} · 追踪：{track_label}", cat.quests.len()), sum_max, l.ts);
    d.text_scaled(&sum_txt, [l.panel[0] + 10.0, bottom_y], l.ts * 0.88, COL_MUTED, false);

    let close_b_hover = down_target == Some(HitTarget::CloseBottom) || mouse_in(mouse, l.close_bottom);
    draw_panel(d, l.close_bottom, if close_b_hover { COL_BTN_GOLD } else { COL_BTN }, COL_ACCENT);
    draw_centered_text(d, l.close_bottom, "关闭任务书", l.ts, COL_TEXT);

    // 顶部 2.5 秒回执横幅
    if let Some(b) = banner_clone {
        let border = if b.success { 0xFF6EDB8A } else { 0xFFFF7B72 };
        let bg = if b.success { 0xF0123320 } else { 0xF0381818 };
        draw_panel(d, l.banner, bg, border);
        let txt = fit_scaled(d, &b.text, l.banner[2] - 12.0, l.ts);
        draw_centered_text(d, l.banner, &txt, l.ts * 0.92, COL_TEXT);
    }
}

fn l_scroll_frac(l: &Layout) -> f32 {
    if l.max_scroll <= 0.0 { return 0.0; }
    l.rows.first().map(|r| (l.list_inner[1] - r.rect[1]) / l.max_scroll).unwrap_or(0.0)
}

fn draw_reward_text(d: &mut dyn DrawContext, text: &str, dx: f32, r: [f32; 4], max_w: f32, ts: f32) {
    let fit = fit_scaled(d, text, max_w, ts);
    d.text_scaled(&fit, [dx, r[1] + (r[3] - 9.0 * ts) * 0.5], ts * 0.85, COL_ACCENT, false);
}

fn server_view_of(st: Option<&QuestProgress>, id: &str) -> (u8, u32) {
    st.and_then(|s| s.synced_view.get(id).copied()).unwrap_or((0, 0))
}

fn status_short(s: QuestStatus) -> &'static str {
    match s {
        QuestStatus::Locked => "未解锁",
        QuestStatus::InProgress => "进行",
        QuestStatus::ReadyToClaim => "可领",
        QuestStatus::Completed => "已领",
    }
}

fn mouse_in(mouse: [f32; 2], r: [f32; 4]) -> bool {
    in_rect(r, mouse)
}

fn draw_centered_text(d: &mut dyn DrawContext, r: [f32; 4], text: &str, ts: f32, argb: u32) {
    let fit = fit_scaled(d, text, r[2] - 6.0, ts);
    let tw = d.text_width(&fit) * ts;
    let tx = r[0] + ((r[2] - tw) * 0.5).max(3.0);
    let ty = r[1] + ((r[3] - 9.0 * ts) * 0.5).max(1.0);
    d.text_scaled(&fit, [tx, ty], ts, argb, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_height_at_least_22_and_close_buttons_clear_of_native_corners() {
        let cat = catalog();
        for big in [false, true] {
            let l = compute_layout(555.0, 256.0, big, cat, 0, 0, 0.0);
            assert!(l.row_h >= 22.0);
            // 原生左上角 H/... 约 (3,3,72,24) -> 面板在 y>=34
            assert!(l.panel[1] >= 32.0);
            // 原生右上角 Back 约 (sw-53, 3, 50, 36) -> 关闭按钮右边不超过 sw-60
            assert!(l.close_hdr[0] + l.close_hdr[2] <= 555.0 - 60.0);
            assert!(l.close_bottom[0] + l.close_bottom[2] <= 555.0 - 60.0);
            // 两个关闭按钮都能命中
            assert_eq!(hit_test(&l, center(l.close_hdr)), Some(HitTarget::Close));
            assert_eq!(hit_test(&l, center(l.close_bottom)), Some(HitTarget::CloseBottom));
        }
    }

    fn center(r: [f32; 4]) -> [f32; 2] {
        [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5]
    }

    #[test]
    fn press_then_release_under_7px_triggers_and_over_7px_does_not() {
        let cat = catalog();
        let mut st = UiState::default();
        st.last_size = [555.0, 256.0];
        st.sync_catalog_defaults(cat);

        // 切章：模拟手指点第二章页签，位移 3px (<7) -> 切换并弹 2.5 秒横幅
        let l0 = st.layout(cat, false);
        assert!(l0.tabs.len() >= 2);
        let tab1_c = center(l0.tabs[1].rect);
        st.on_press(cat, false, tab1_c);
        let (consume, eff) = st.on_release(cat, false, [tab1_c[0] + 3.0, tab1_c[1] + 2.0], 100);
        assert!(consume);
        assert!(eff.is_none());
        assert_eq!(st.chapter_idx, 1);
        assert!(st.banner_tick(100).is_some(), "切章立即有回执横幅");
        assert!(st.banner_tick(100 + BANNER_TICKS - 1).is_some(), "2.5 秒内横幅可见");
        assert!(st.banner_tick(100 + BANNER_TICKS).is_none(), "2.5 秒后横幅消失");

        // 回到第一章，测试拖动 ≥7px 后不触发按钮
        st.chapter_idx = 0;
        st.selected_qi = 0;
        let l1 = st.layout(cat, false);
        let track_c = center(l1.track_btn);
        st.on_press(cat, false, track_c);
        st.on_drag(cat, false, [track_c[0], track_c[1] + 8.0], [0.0, 8.0], 1.0);
        let (_c, eff2) = st.on_release(cat, false, [track_c[0], track_c[1] + 8.0], 200);
        assert!(eff2.is_none(), "位移 8px >= 7px 不得触发按钮");

        // 位移 6.5px < 7px 且松开仍在原按钮 -> 触发命令
        st.on_press(cat, false, track_c);
        let (_c2, eff3) = st.on_release(cat, false, [track_c[0] + 6.5, track_c[1]], 300);
        match eff3 {
            Some(UiEffect::RawCommand(cmd)) => assert!(cmd.starts_with("/quest track ")),
            other => panic!("expected track command, got {other:?}"),
        }
    }

    #[test]
    fn scroll_sensitivity_scales_scrolling_and_cancels_click() {
        // 构造 30 个任务的一章测试长列表
        let mut owned = Vec::new();
        for i in 0..30 {
            let js = format!(r##"{{"id":"questcore:q{i}","chapter":"长章","title":"任务{i}","objective":{{"type":"kill","target":"minecraft:zombie","count":3}},"prerequisites":[],"reward":{{"type":"xp","count":1}}}}"##);
            owned.push(js);
        }
        let refs: Vec<(&str, &str)> = owned.iter().map(|s| ("q.json", s.as_str())).collect();
        let cat = crate::quest_def::build_catalog(&refs);

        let mut slow = UiState { last_size: [555.0, 256.0], selected_qi: 0, ..UiState::default() };
        let first_row_y = center(slow.layout(&cat, false).rows[0].rect);
        slow.on_press(&cat, false, first_row_y);
        slow.on_scroll(&cat, false, first_row_y, [-1.0, -2.0], 0.5); // 负 scroll[1] = 向下滚
        let y_slow = slow.scroll_y;
        assert!(y_slow > 0.0);
        let (_c, eff) = slow.on_release(&cat, false, first_row_y, 10);
        assert!(eff.is_none(), "发生滚动后松开不得触发行选中");

        let mut fast = UiState { last_size: [555.0, 256.0], selected_qi: 0, ..UiState::default() };
        fast.on_scroll(&cat, false, first_row_y, [-1.0, -2.0], 2.0);
        assert!(fast.scroll_y > y_slow * 2.0, "灵敏度 2.0 应明显比 0.5 滚得远");
    }
}
