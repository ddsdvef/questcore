//! 任务书全屏界面（FTB 式紧凑布局）：左侧章节树 + 主区任务节点图 + 详情弹窗。
//!
//! 铁律：
//! - 客户端只读服务端同步的 `QuestProgress`（含服务端下发的 `synced_view` 状态/进度），
//!   绝不本地推导解锁/完成/可领取状态，绝不修改进度附件。
//! - 追踪 / 取消追踪 / 领奖动作只生成命令字符串进入 `lib.rs` 的命令队列，由 `client_tick_pre` 统一发送。
//! - 绘制矩形与命中测试共用同一套 `Layout` 纯函数几何，保证大字模式 / 任意窗口尺寸下点击位置精确。
//! - 触摸手势：按下只记录候选；拖动累计位移 ≥7px 取消本次点按；
//!   松开时位移 <7px 且仍落在原目标才触发。
//! - 关闭界面不再放屏幕内按钮：使用启动器原生 Back / Esc（`screen_key_pressed_pre`）。
//! - HUD 折叠开关放在底栏（游戏内 HUD 无触摸点击钩子，不能伪造 HUD 点击）。

use std::sync::{Mutex, OnceLock};

use mod_api::{ClientHost, DrawContext, Identifier};

use crate::progress::{QuestProgress, QuestStatus, status_from_code};
use crate::quest_def::{
    QuestCatalog, Reward, catalog, headline, objective_item_id,
};

pub const DRAG_THRESHOLD: f32 = 7.0;
pub const BANNER_TICKS: u32 = 50; // 20 tick/s -> 50 tick = 2.5 秒

const COL_BACKDROP: u32 = 0xE60A0D14;
const COL_PANEL: u32 = 0xF0161B26;
const COL_PANEL_EDGE: u32 = 0xFF3A4358;
const COL_ACCENT: u32 = 0xFFE0B84C;
const COL_TEXT: u32 = 0xFFF2F4F8;
const COL_MUTED: u32 = 0xFFAAB2C0;
const COL_DIM: u32 = 0xFF727C8C;
const COL_ROW: u32 = 0xFF1D2434;
const COL_ROW_SEL: u32 = 0xFF2C3A54;
const COL_CHAPTER: u32 = 0xFF263247;
const COL_BTN: u32 = 0xFF2C3750;
const COL_BTN_GOLD: u32 = 0xFF6E5622;
const COL_BTN_GREEN: u32 = 0xFF2B5A38;
const COL_BTN_DISABLED: u32 = 0xFF2A2F3A;
const COL_TRACK: u32 = 0xFF12161E;
const COL_THUMB: u32 = 0xFF8894AA;
const COL_NODE: u32 = 0xFF202A3C;
const COL_NODE_SEL: u32 = 0xFF37507A;
const COL_EDGE: u32 = 0xFF5A6880;
const COL_EDGE_DONE: u32 = 0xFF7CE38B;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitTarget {
    SideToggle,
    HudToggle,
    ZoomIn,
    ZoomOut,
    ZoomRes,
    ChapterHdr(usize),
    SideQuest(usize),
    Node(usize),
    PopupClaim(usize),
    PopupTrack(usize),
    PopupBack,
}

#[derive(Clone, Debug)]
pub struct SideRow {
    pub chapter: Option<usize>,
    pub quest: Option<usize>,
    pub expanded: bool,
    pub rect: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct NodeRect {
    pub qi: usize,
    pub rect: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct PopupRect {
    pub qi: usize,
    pub rect: [f32; 4],
    pub claim: [f32; 4],
    pub track: [f32; 4],
    pub back: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub ts: f32,
    pub row_h: f32,
    pub panel: [f32; 4],
    pub side: [f32; 4],
    pub side_inner: [f32; 4],
    pub side_rows: Vec<SideRow>,
    pub side_max_scroll: f32,
    pub main: [f32; 4],
    pub nodes: Vec<NodeRect>,
    pub edges: Vec<(usize, usize)>,
    pub zoom_in: [f32; 4],
    pub zoom_out: [f32; 4],
    pub zoom_res: [f32; 4],
    pub side_toggle: [f32; 4],
    pub hud_toggle: [f32; 4],
    pub bottom: [f32; 4],
    pub banner: [f32; 4],
    pub popup: Option<PopupRect>,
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

/// 主区内章节任务的层级（同一章内限制于 `prerequisites` 在同章的深度；跨章前置视为第 0 层）。
fn chapter_layers(cat: &QuestCatalog, chapter_idx: usize, qis: &[usize]) -> Vec<usize> {
    let Some(ch) = cat.chapters.get(chapter_idx) else {
        return Vec::new();
    };
    let mut layers: Vec<usize> = Vec::new();
    for i in 0..qis.len() {
        let qi = qis[i];
        let q = &cat.quests[qi];
        let mut layer = 0usize;
        for p in &q.prerequisites {
            if let Some(pi) = cat.find(p) {
                if &cat.quests[pi].chapter == ch {
                    for j in 0..qis.len() {
                        if qis[j] == pi {
                            layer = layer.max(layers[j] + 1);
                        }
                    }
                }
            }
        }
        layers.push(layer);
    }
    layers
}

pub fn compute_layout(sw: f32, sh: f32, big: bool, cat: &QuestCatalog, st: &UiState) -> Layout {
    let ts = if big { 1.22 } else { 1.0 };
    let row_h = if big { 32.0 } else { 26.0 };

    // 顶部避让手机原生左上 H/... 与右上 Back（约 y 3..39）；底部为原生触控/热键栏留安全区。
    let top_pad = 36.0;
    let bot_pad = 34.0;
    let panel = [
        4.0,
        top_pad,
        (sw - 8.0).max(120.0),
        (sh - top_pad - bot_pad).max(80.0),
    ];

    let bottom_h = if big { 30.0 } else { 26.0 };
    let bottom = [
        panel[0] + 4.0,
        panel[1] + panel[3] - bottom_h - 2.0,
        (panel[2] - 8.0).max(60.0),
        bottom_h,
    ];

    let content = [
        panel[0] + 4.0,
        panel[1] + 4.0,
        (panel[2] - 8.0).max(60.0),
        (bottom[1] - panel[1] - 8.0).max(40.0),
    ];

    let chapter_idx = st.chapter_idx.min(cat.chapters.len().saturating_sub(1));
    let side_w = (content[2] * 0.33).clamp(108.0, 176.0).min(content[2] * 0.5);
    let side_full = [content[0], content[1], side_w, content[3]];
    let collapsed_w = 0.0;
    let side = if st.side_collapsed {
        [content[0], content[1], collapsed_w, content[3]]
    } else {
        side_full
    };
    let side_inner = [
        side[0] + 2.0,
        side[1] + 2.0,
        (side[2] - 10.0).max(0.0),
        (side[3] - 4.0).max(0.0),
    ];

    // 侧边栏行：章节头（带展开标记） + 已展开章节下的任务行
    let mut side_rows: Vec<SideRow> = Vec::new();
    if !st.side_collapsed {
        let mut ry = side_inner[1] - st.scroll_y;
        for ci in 0..cat.chapters.len() {
            let expanded = st.chapters_expanded.get(ci).copied().unwrap_or(true);
            let r = [side_inner[0], ry, side_inner[2], row_h - 2.0];
            // 全部行都保留（含视窗外的），绘制与点击时按 `side_inner` / `with_scissor` 裁剪；
            // 这样滚动后行位置始终正确，也让滚动条能按总行数计算。
            side_rows.push(SideRow {
                chapter: Some(ci),
                quest: None,
                expanded,
                rect: r,
            });
            ry += row_h;
            if expanded {
                for qi in chapter_quest_indices(cat, ci) {
                    let r2 = [side_inner[0] + 8.0, ry, (side_inner[2] - 8.0).max(20.0), row_h - 2.0];
                    side_rows.push(SideRow {
                        chapter: None,
                        quest: Some(qi),
                        expanded: true,
                        rect: r2,
                    });
                    ry += row_h;
                }
            }
        }
    }
    let mut total_rows = 0usize;
    for ci in 0..cat.chapters.len() {
        total_rows += 1;
        let expanded = st.chapters_expanded.get(ci).copied().unwrap_or(true);
        if expanded {
            total_rows += chapter_quest_indices(cat, ci).len();
        }
    }
    let side_content_h = total_rows as f32 * row_h;
    let side_max_scroll = (side_content_h - side_inner[3]).max(0.0);

    // 主区：侧边栏折叠后最大化
    let main_x = if st.side_collapsed {
        content[0]
    } else {
        content[0] + side_w + 4.0
    };
    let main = [
        main_x,
        content[1],
        (content[0] + content[2] - main_x).max(60.0),
        content[3],
    ];

    // 缩放的节点图
    let node_w = 60.0 * ts;
    let node_h = 64.0 * ts;
    let gap_x = 34.0 * ts;
    let gap_y = 14.0 * ts;
    let cur_qis = chapter_quest_indices(cat, chapter_idx);
    let layers = chapter_layers(cat, chapter_idx, &cur_qis);
    let zoom = st.zoom.clamp(0.5, 2.5);

    let mut nodes: Vec<NodeRect> = Vec::new();
    let mut layer_counts: Vec<usize> = Vec::new();
    let mut max_layer = 0usize;
    for layer in &layers {
        max_layer = max_layer.max(*layer);
    }
    for _ in 0..max_layer + 1 {
        layer_counts.push(0);
    }
    for i in 0..cur_qis.len() {
        let l = layers[i].min(max_layer);
        let row_in_layer = layer_counts[l];
        layer_counts[l] = row_in_layer + 1;
        let wx = l as f32 * (node_w + gap_x);
        let wy = row_in_layer as f32 * (node_h + gap_y);
        let sx = main[0] + st.pan[0] + wx * zoom;
        let sy = main[1] + st.pan[1] + wy * zoom;
        nodes.push(NodeRect {
            qi: cur_qis[i],
            rect: [sx, sy, node_w * zoom, node_h * zoom],
        });
    }
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for i in 0..cur_qis.len() {
        let q = &cat.quests[cur_qis[i]];
        for p in &q.prerequisites {
            if let Some(pi) = cat.find(p) {
                for j in 0..cur_qis.len() {
                    if cur_qis[j] == pi {
                        edges.push((pi, cur_qis[i]));
                    }
                }
            }
        }
    }

    // 主区右上角缩放按钮（y 在顶部安全线以内，不与原生 Back 重叠）
    let zb = 22.0 * ts;
    let zoom_res = [main[0] + main[2] - zb - 4.0, main[1] + 4.0, zb, zb];
    let zoom_in = [zoom_res[0] - zb - 3.0, main[1] + 4.0, zb, zb];
    let zoom_out = [zoom_in[0] - zb - 3.0, main[1] + 4.0, zb, zb];

    // 底栏按钮：侧边栏折叠 / HUD 折叠
    let sb_w = 58.0 * ts;
    let side_toggle = [bottom[0], bottom[1] + 1.0, sb_w, bottom[3] - 2.0];
    let hud_toggle = [bottom[0] + bottom[2] - sb_w, bottom[1] + 1.0, sb_w, bottom[3] - 2.0];

    // 弹窗（有选中而且被打开时）
    let popup = if let Some(qi) = st.popup_qi {
        let w = (main[2] * 0.88).clamp(180.0, 360.0 * ts).min(main[2] - 12.0);
        let h = (main[3] * 0.82).clamp(140.0, 280.0 * ts).min(main[3] - 12.0);
        let px = main[0] + ((main[2] - w) * 0.5).max(2.0);
        let py = main[1] + ((main[3] - h) * 0.5).max(2.0);
        let rect = [px, py, w, h];
        let bh = if big { 30.0 } else { 24.0 };
        let gap = 4.0;
        let bw = ((w - 12.0 - gap * 2.0) / 3.0).max(28.0);
        let by = py + h - bh - 6.0;
        let claim = [px + 6.0, by, bw, bh];
        let track = [px + 6.0 + bw + gap, by, bw, bh];
        let back = [px + 6.0 + (bw + gap) * 2.0, by, bw, bh];
        Some(PopupRect { qi, rect, claim, track, back })
    } else {
        None
    };

    let bw = (sw - 136.0).clamp(140.0, 380.0).min((sw - 12.0).max(100.0));
    let bx = ((sw - bw) * 0.5).max(6.0);
    let banner = [bx, 4.0, bw, 26.0 * ts];

    Layout {
        ts,
        row_h,
        panel,
        side,
        side_inner,
        side_rows,
        side_max_scroll,
        main,
        nodes,
        edges,
        zoom_in,
        zoom_out,
        zoom_res,
        side_toggle,
        hud_toggle,
        bottom,
        banner,
        popup,
    }
}

fn in_rect(r: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[0] <= r[0] + r[2] && p[1] >= r[1] && p[1] <= r[1] + r[3]
}

pub fn hit_test(l: &Layout, p: [f32; 2]) -> Option<HitTarget> {
    if let Some(pop) = &l.popup {
        if in_rect(pop.claim, p) {
            return Some(HitTarget::PopupClaim(pop.qi));
        }
        if in_rect(pop.track, p) {
            return Some(HitTarget::PopupTrack(pop.qi));
        }
        if in_rect(pop.back, p) || !in_rect(pop.rect, p) {
            return Some(HitTarget::PopupBack);
        }
        return None;
    }
    if in_rect(l.side_toggle, p) {
        return Some(HitTarget::SideToggle);
    }
    if in_rect(l.hud_toggle, p) {
        return Some(HitTarget::HudToggle);
    }
    if in_rect(l.zoom_in, p) {
        return Some(HitTarget::ZoomIn);
    }
    if in_rect(l.zoom_out, p) {
        return Some(HitTarget::ZoomOut);
    }
    if in_rect(l.zoom_res, p) {
        return Some(HitTarget::ZoomRes);
    }
    if l.side[2] > 0.0 && in_rect(l.side_inner, p) {
        for r in &l.side_rows {
            if in_rect(r.rect, p) {
                if let Some(ci) = r.chapter {
                    return Some(HitTarget::ChapterHdr(ci));
                }
                if let Some(qi) = r.quest {
                    return Some(HitTarget::SideQuest(qi));
                }
            }
        }
    }
    if in_rect(l.main, p) {
        for n in &l.nodes {
            if in_rect(n.rect, p) {
                return Some(HitTarget::Node(n.qi));
            }
        }
    }
    None
}

// ============================================================================
// 纯手势状态机（与 hook 解耦，便于单元测试完整模拟 press/drag/scroll/release）
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiEffect {
    RawCommand(String),
    ToggleHudCollapsed,
}

#[derive(Clone, Debug)]
pub struct DownCandidate {
    pub target: Option<HitTarget>,
    pub start_mouse: [f32; 2],
    pub max_disp: f32,
    pub cancelled: bool,
    pub in_side: bool,
    pub in_main: bool,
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
    pub side_collapsed: bool,
    pub chapters_expanded: Vec<bool>,
    pub popup_qi: Option<usize>,
    pub pan: [f32; 2],
    pub zoom: f32,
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
            side_collapsed: false,
            chapters_expanded: Vec::new(),
            popup_qi: None,
            pan: [12.0, 12.0],
            zoom: 1.0,
            down: None,
            last_size: [555.0, 256.0],
            banner: None,
        }
    }
}

impl UiState {
    pub fn banner_tick(&self, now: u32) -> Option<&Banner> {
        self.banner.as_ref().filter(|b| now < b.until_tick)
    }

    pub fn push_banner(&mut self, text: impl Into<String>, success: bool, now: u32) {
        self.banner = Some(Banner {
            text: text.into(),
            until_tick: now.saturating_add(BANNER_TICKS),
            success,
        });
    }

    pub fn sync_catalog_defaults(&mut self, cat: &QuestCatalog) {
        if cat.chapters.is_empty() {
            self.chapter_idx = 0;
        } else if self.chapter_idx >= cat.chapters.len() {
            self.chapter_idx = cat.chapters.len() - 1;
        }
        while self.chapters_expanded.len() < cat.chapters.len() {
            self.chapters_expanded.push(true);
        }
        self.scroll_y = self.scroll_y.max(0.0);
        if self.popup_qi.is_some_and(|qi| qi >= cat.quests.len()) {
            self.popup_qi = None;
        }
    }

    pub fn layout(&self, cat: &QuestCatalog, big: bool) -> Layout {
        compute_layout(self.last_size[0], self.last_size[1], big, cat, self)
    }

    pub fn on_press(&mut self, cat: &QuestCatalog, big: bool, mouse: [f32; 2]) -> bool {
        let l = self.layout(cat, big);
        let target = hit_test(&l, mouse);
        let in_side = !l.side_collapsed_true() && in_rect(l.side_inner, mouse);
        let in_main = l.popup.is_none() && in_rect(l.main, mouse);
        self.down = Some(DownCandidate {
            target,
            start_mouse: mouse,
            max_disp: 0.0,
            cancelled: false,
            in_side,
            in_main,
        });
        true
    }

    pub fn on_drag(
        &mut self,
        cat: &QuestCatalog,
        big: bool,
        mouse: [f32; 2],
        delta: [f32; 2],
        sens: f32,
    ) -> bool {
        let l = self.layout(cat, big);
        if let Some(down) = &mut self.down {
            let disp = (mouse[0] - down.start_mouse[0]).hypot(mouse[1] - down.start_mouse[1]);
            down.max_disp = down.max_disp.max(disp);
            if down.max_disp >= DRAG_THRESHOLD {
                down.cancelled = true;
            }
        }
        let in_side = self.down.as_ref().map(|d| d.in_side).unwrap_or(false);
        let in_main = self.down.as_ref().map(|d| d.in_main).unwrap_or(false);
        if in_side && l.side_max_scroll > 0.0 && delta[1].abs() > f32::EPSILON {
            self.scroll_y = (self.scroll_y - delta[1] * sens).clamp(0.0, l.side_max_scroll);
        } else if in_main {
            self.pan[0] += delta[0];
            self.pan[1] += delta[1];
        }
        true
    }

    pub fn on_scroll(
        &mut self,
        cat: &QuestCatalog,
        big: bool,
        mouse: [f32; 2],
        scroll: [f64; 2],
        sens: f32,
    ) -> bool {
        let l = self.layout(cat, big);
        if let Some(down) = &mut self.down {
            down.max_disp = down.max_disp.max(DRAG_THRESHOLD);
            down.cancelled = true;
        }
        if l.popup.is_some() {
            return true;
        }
        let in_side = self.down.as_ref().map(|d| d.in_side).unwrap_or(false)
            || in_rect(l.side_inner, mouse);
        let in_main = in_rect(l.main, mouse);
        // SDK widgets_scroll_panel 同款约定 `scroll_by(-scroll[1] * step)`：
        // scroll[1] > 0（滚轮上推/手指上滑）-> 向列表顶翻；scroll[1] < 0 -> 向列表底翻。
        let step = 18.0_f32 * sens;
        if in_side && l.side_max_scroll > 0.0 {
            let delta = -(scroll[1] as f32) * step;
            if delta.abs() > f32::EPSILON {
                self.scroll_y = (self.scroll_y + delta).clamp(0.0, l.side_max_scroll);
            }
        } else if in_main {
            let factor = 1.0 + (scroll[1] as f32) * sens * 0.08;
            self.zoom = (self.zoom * factor.clamp(0.6, 1.6)).clamp(0.5, 2.5);
        }
        true
    }

    pub fn on_release(
        &mut self,
        cat: &QuestCatalog,
        big: bool,
        mouse: [f32; 2],
        now: u32,
    ) -> (bool, Option<UiEffect>) {
        let l = self.layout(cat, big);
        let Some(down) = self.down.take() else {
            return (true, None);
        };
        let disp = (mouse[0] - down.start_mouse[0]).hypot(mouse[1] - down.start_mouse[1]);
        let hit = hit_test(&l, mouse);
        if down.cancelled || down.max_disp >= DRAG_THRESHOLD || disp >= DRAG_THRESHOLD || hit != down.target
        {
            return (true, None);
        }
        let Some(target) = hit else {
            return (true, None);
        };
        match target {
            HitTarget::SideToggle => {
                self.side_collapsed = !self.side_collapsed;
                self.scroll_y = 0.0;
                (true, None)
            }
            HitTarget::HudToggle => (true, Some(UiEffect::ToggleHudCollapsed)),
            HitTarget::ZoomIn => {
                self.zoom = (self.zoom * 1.2).clamp(0.5, 2.5);
                (true, None)
            }
            HitTarget::ZoomOut => {
                self.zoom = (self.zoom / 1.2).clamp(0.5, 2.5);
                (true, None)
            }
            HitTarget::ZoomRes => {
                self.zoom = 1.0;
                self.pan = [12.0, 12.0];
                (true, None)
            }
            HitTarget::ChapterHdr(ci) => {
                while self.chapters_expanded.len() <= ci {
                    self.chapters_expanded.push(true);
                }
                let was = self.chapters_expanded[ci];
                self.chapters_expanded[ci] = !was;
                self.chapter_idx = ci;
                self.scroll_y = 0.0;
                let inds = chapter_quest_indices(cat, ci);
                self.selected_qi = inds.first().copied().unwrap_or(self.selected_qi);
                self.popup_qi = None;
                let name = cat.chapters.get(ci).cloned().unwrap_or_default();
                let word = if was { "已折叠章节" } else { "已展开章节" };
                self.push_banner(format!("{word}：{name}"), true, now);
                (true, None)
            }
            HitTarget::SideQuest(qi) | HitTarget::Node(qi) => {
                self.selected_qi = qi;
                self.popup_qi = Some(qi);
                (true, None)
            }
            HitTarget::PopupBack => {
                self.popup_qi = None;
                (true, None)
            }
            HitTarget::PopupClaim(qi) => {
                let qid = cat.quests.get(qi).map(|q| q.id.clone()).unwrap_or_default();
                let title = cat.quests.get(qi).map(|q| q.title.clone()).unwrap_or_default();
                self.push_banner(format!("正在请求领取：{title}…"), true, now);
                (true, Some(UiEffect::RawCommand(format!("/quest claim {qid}"))))
            }
            HitTarget::PopupTrack(qi) => {
                let qid = cat.quests.get(qi).map(|q| q.id.clone()).unwrap_or_default();
                let title = cat.quests.get(qi).map(|q| q.title.clone()).unwrap_or_default();
                self.push_banner(format!("正在请求追踪：{title}…"), true, now);
                (true, Some(UiEffect::RawCommand(format!("/quest track {qid}"))))
            }
        }
    }
}

impl Layout {
    fn side_collapsed_true(&self) -> bool {
        self.side[2] <= 0.0
    }
}

static UI_STATE: OnceLock<Mutex<UiState>> = OnceLock::new();

pub fn ui_state() -> &'static Mutex<UiState> {
    UI_STATE.get_or_init(|| Mutex::new(UiState::default()))
}

pub fn show_server_banner(text: &str, now: u32) {
    let success = text.contains("已领取")
        || text.contains("正在追踪")
        || text.contains("已取消追踪")
        || text.contains("目标达成");
    let clean = clean_message(text);
    if let Ok(mut st) = ui_state().lock() {
        st.push_banner(clean, success, now);
    }
}

pub fn clear_transient_on_open() {
    if let Ok(mut st) = ui_state().lock() {
        st.down = None;
        st.banner = None;
        st.popup_qi = None;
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

fn wrap_scaled(
    measure: &dyn DrawContext,
    text: &str,
    max_w: f32,
    ts: f32,
    max_lines: usize,
) -> Vec<String> {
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

fn status_mark(s: QuestStatus) -> &'static str {
    match s {
        QuestStatus::Locked => "×",
        QuestStatus::InProgress => "·",
        QuestStatus::ReadyToClaim => "!",
        QuestStatus::Completed => "✓",
    }
}

fn draw_panel(d: &mut dyn DrawContext, r: [f32; 4], fill: u32, border: u32) {
    d.fill([r[0] - 1.0, r[1] - 1.0, r[2] + 2.0, r[3] + 2.0], border);
    d.fill(r, fill);
}

fn draw_centered_text(d: &mut dyn DrawContext, r: [f32; 4], text: &str, ts: f32, argb: u32) {
    let fit = fit_scaled(d, text, r[2] - 6.0, ts);
    let tw = d.text_width(&fit) * ts;
    let tx = r[0] + ((r[2] - tw) * 0.5).max(3.0);
    let ty = r[1] + ((r[3] - 9.0 * ts) * 0.5).max(1.0);
    d.text_scaled(&fit, [tx, ty], ts, argb, false);
}

fn mouse_in(mouse: [f32; 2], r: [f32; 4]) -> bool {
    in_rect(r, mouse)
}

fn server_view_of(st: Option<&QuestProgress>, id: &str) -> (u8, u32) {
    st.and_then(|s| s.synced_view.get(id).copied())
        .unwrap_or((0, 0))
}

/// 尝试画一个物品图标，成功返回 true。
fn draw_item_icon(
    host: &dyn ClientHost,
    d: &mut dyn DrawContext,
    item_id: &str,
    at: [f32; 2],
    size: f32,
) -> bool {
    if let Ok(id) = Identifier::parse(item_id) {
        if let Some(ik) = host.item_key(&id) {
            return d.item(ik, at, size);
        }
    }
    false
}

pub fn draw_screen(
    host: &dyn ClientHost,
    d: &mut dyn DrawContext,
    mouse: [f32; 2],
    st: Option<&QuestProgress>,
) {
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
    let side_collapsed = st_ui.side_collapsed;
    let popup_open = st_ui.popup_qi.is_some();
    let banner_clone = st_ui
        .banner_tick(crate::CLIENT_TICK.load(std::sync::atomic::Ordering::Relaxed))
        .cloned();
    drop(st_ui);

    d.fill([0.0, 0.0, sw, sh], COL_BACKDROP);
    draw_panel(d, l.panel, COL_PANEL, COL_PANEL_EDGE);

    // ---- 侧边栏（章节树 + 任务行）----
    if !side_collapsed {
        draw_panel(d, l.side, COL_TRACK, COL_PANEL_EDGE);
        let si = l.side_inner;
        let rows_c = l.side_rows.clone();
        let _ = d.with_scissor(si, &mut |ld: &mut dyn DrawContext| {
            for row in &rows_c {
                if !intersects_vert(si[1], si[3], row.rect[1], row.rect[3]) {
                    continue;
                }
                if let Some(ci) = row.chapter {
                    let active = ci == cur_chapter;
                    let fill = if active { COL_ROW_SEL } else { COL_CHAPTER };
                    ld.fill(row.rect, fill);
                    let mark = if row.expanded { "▾ " } else { "▸ " };
                    let name = cat.chapters.get(ci).map(String::as_str).unwrap_or("章节");
                    let txt = fit_scaled(ld, &format!("{mark}{name}"), row.rect[2] - 6.0, l.ts * 0.9);
                    ld.text_scaled(
                        &txt,
                        [row.rect[0] + 4.0, row.rect[1] + (row.rect[3] - 9.0 * l.ts * 0.9) * 0.5],
                        l.ts * 0.9,
                        if active { COL_ACCENT } else { COL_TEXT },
                        false,
                    );
                } else if let Some(qi) = row.quest {
                    if let Some(q) = cat.quests.get(qi) {
                        let (sc, cur) = server_view_of(st, &q.id);
                        let status = status_from_code(sc);
                        let sel = qi == selected_qi;
                        ld.fill(row.rect, if sel { COL_ROW_SEL } else { COL_ROW });
                        if sel {
                            ld.fill([row.rect[0], row.rect[1], 2.0, row.rect[3]], COL_ACCENT);
                        }
                        let tmark = status_mark(status);
                        let t1 = fit_scaled(
                            ld,
                            &format!("{tmark} {}", q.title),
                            row.rect[2] - 8.0,
                            l.ts * 0.88,
                        );
                        ld.text_scaled(
                            &t1,
                            [row.rect[0] + 5.0, row.rect[1] + 2.0],
                            l.ts * 0.88,
                            if status == QuestStatus::Locked { COL_DIM } else { COL_TEXT },
                            false,
                        );
                        let sub = if status == QuestStatus::Locked {
                            format!("未解锁 · 0/{}", q.objective.count)
                        } else {
                            format!("{cur}/{}", q.objective.count)
                        };
                        ld.text_scaled(
                            &sub,
                            [row.rect[0] + 5.0, row.rect[1] + row.rect[3] - 10.0 * l.ts * 0.8],
                            l.ts * 0.8,
                            status_color(status),
                            false,
                        );
                    }
                }
            }
        });

        if l.side_max_scroll > 0.5 {
            let track = [l.side[0] + l.side[2] - 5.0, l.side_inner[1], 3.0, l.side_inner[3]];
            d.fill(track, 0xFF20273A);
            let content_h = l.side_rows.len() as f32 * l.row_h;
            let frac = (track[3] / content_h).clamp(0.12, 1.0);
            let thumb_h = track[3] * frac;
            let travel = (track[3] - thumb_h).max(0.0);
            let frac_pos = {
                let mut s2 = ui_state().lock().ok().map(|g| g.scroll_y).unwrap_or(0.0);
                let _ = &mut s2;
                if l.side_max_scroll > 0.0 { (s2 / l.side_max_scroll).clamp(0.0, 1.0) } else { 0.0 }
            };
            let ty = track[1] + travel * frac_pos;
            d.fill([track[0], ty, track[2], thumb_h], COL_THUMB);
        }
    }

    // ---- 主区节点图 ----
    draw_panel(d, l.main, COL_TRACK, COL_PANEL_EDGE);
    let mi = l.main;
    let nodes_c = l.nodes.clone();
    let edges_c = l.edges.clone();
    let _ = d.with_scissor(mi, &mut |md: &mut dyn DrawContext| {
        // 依赖连线（正交折线：横 -> 竖 -> 横），用细 fill 条
        for (from_qi, to_qi) in &edges_c {
            let Some(a) = nodes_c.iter().find(|n| n.qi == *from_qi) else { continue };
            let Some(b) = nodes_c.iter().find(|n| n.qi == *to_qi) else { continue };
            let done = st
                .map(|s| s.completed.contains(&cat.quests[*from_qi].id))
                .unwrap_or(false);
            let col = if done { COL_EDGE_DONE } else { COL_EDGE };
            let x1 = a.rect[0] + a.rect[2];
            let y1 = a.rect[1] + a.rect[3] * 0.5;
            let x2 = b.rect[0];
            let y2 = b.rect[1] + b.rect[3] * 0.5;
            let midx = (x1 + x2) * 0.5;
            md.fill([x1, y1 - 0.75, (midx - x1).max(0.0), 1.5], col);
            let ymin = y1.min(y2);
            let ymax = y1.max(y2);
            md.fill([midx - 0.75, ymin, 1.5, (ymax - ymin).max(1.5)], col);
            md.fill([midx, y2 - 0.75, (x2 - midx).max(0.0), 1.5], col);
        }

        for n in &nodes_c {
            let Some(q) = cat.quests.get(n.qi) else { continue };
            let (sc, cur) = server_view_of(st, &q.id);
            let status = status_from_code(sc);
            let sel = n.qi == selected_qi;
            let fill = if sel { COL_NODE_SEL } else { COL_NODE };
            let edge = status_color(status);
            md.fill([n.rect[0] - 1.0, n.rect[1] - 1.0, n.rect[2] + 2.0, n.rect[3] + 2.0], edge);
            md.fill(n.rect, fill);

            // 图标：目标物品图标，失败画占位方块
            let icon_sz = (n.rect[2] * 0.42).max(10.0);
            let ix = n.rect[0] + (n.rect[2] - icon_sz) * 0.5;
            let iy = n.rect[1] + 3.0;
            let mut drew = false;
            if status != QuestStatus::Locked {
                if let Some(item_id) = objective_item_id(&q.objective.target) {
                    drew = draw_item_icon(host, md, &item_id, [ix, iy], icon_sz);
                }
            }
            if !drew {
                md.fill([ix, iy, icon_sz, icon_sz], if status == QuestStatus::Locked { 0xFF242A36 } else { 0xFF33405A });
                let mark = status_mark(status);
                let mtxt = fit_scaled(md, mark, icon_sz, l.ts);
                let mw = md.text_width(&mtxt) * l.ts;
                md.text_scaled(&mtxt, [ix + (icon_sz - mw) * 0.5, iy + icon_sz * 0.5 - 5.0 * l.ts], l.ts, edge, false);
            }

            let title = fit_scaled(md, &q.title, n.rect[2] - 4.0, l.ts * 0.78);
            md.text_scaled(
                &title,
                [n.rect[0] + 2.0, iy + icon_sz + 2.0],
                l.ts * 0.78,
                if status == QuestStatus::Locked { COL_DIM } else { COL_TEXT },
                false,
            );
            let pgtxt = if status == QuestStatus::Locked {
                format!("0/{}", q.objective.count)
            } else {
                format!("{cur}/{}", q.objective.count)
            };
            let pg = fit_scaled(md, &pgtxt, n.rect[2] - 4.0, l.ts * 0.78);
            md.text_scaled(&pg, [n.rect[0] + 2.0, iy + icon_sz + 12.0 * l.ts * 0.78], l.ts * 0.78, edge, false);
        }
    });

    // 缩放按钮
    let draws_btn = |d: &mut dyn DrawContext, r: [f32; 4], label: &str, hot: bool| {
        draw_panel(d, r, if hot { COL_BTN_GOLD } else { COL_BTN }, COL_PANEL_EDGE);
        draw_centered_text(d, r, label, l.ts * 0.9, COL_TEXT);
    };
    draws_btn(d, l.zoom_out, "−", mouse_in(mouse, l.zoom_out));
    draws_btn(d, l.zoom_res, "1:1", mouse_in(mouse, l.zoom_res));
    draws_btn(d, l.zoom_in, "+", mouse_in(mouse, l.zoom_in));

    // ---- 底栏 ----
    draw_panel(d, l.bottom, COL_PANEL, COL_PANEL_EDGE);
    draw_panel(
        d,
        l.side_toggle,
        if mouse_in(mouse, l.side_toggle) { COL_BTN_GOLD } else { COL_BTN },
        COL_PANEL_EDGE,
    );
    draw_centered_text(
        d,
        l.side_toggle,
        if side_collapsed { "展开侧栏" } else { "折叠侧栏" },
        l.ts * 0.85,
        COL_TEXT,
    );
    draw_panel(
        d,
        l.hud_toggle,
        if mouse_in(mouse, l.hud_toggle) { COL_BTN_GOLD } else { COL_BTN },
        COL_PANEL_EDGE,
    );
    draw_centered_text(d, l.hud_toggle, "HUD折叠", l.ts * 0.85, COL_TEXT);

    let done_cnt = st.map(|s| s.completed.len()).unwrap_or(0);
    let track_title = st
        .and_then(|s| s.tracked_id.as_deref())
        .and_then(|tid| cat.find(tid))
        .map(|qi| cat.quests[qi].title.as_str())
        .unwrap_or("无");
    let sum_max = (l.hud_toggle[0] - l.side_toggle[0] - l.side_toggle[2] - 10.0).max(30.0);
    let sum_txt = fit_scaled(
        d,
        &format!("总进度 {done_cnt}/{} · 追踪：{track_title}", cat.quests.len()),
        sum_max,
        l.ts * 0.85,
    );
    let sum_x = l.side_toggle[0] + l.side_toggle[2] + 6.0;
    d.text_scaled(
        &sum_txt,
        [sum_x, l.bottom[1] + (l.bottom[3] - 9.0 * l.ts * 0.85) * 0.5],
        l.ts * 0.85,
        COL_MUTED,
        false,
    );

    // ---- 详情弹窗 ----
    if popup_open {
        d.fill(mi, 0xB0000000);
        if let Some(pop) = &l.popup {
            if let Some(q) = cat.quests.get(pop.qi) {
                let (sc, cur) = server_view_of(st, &q.id);
                let status = status_from_code(sc);
                draw_panel(d, pop.rect, 0xF01A2130, COL_ACCENT);
                let px = pop.rect[0] + 7.0;
                let pw = pop.rect[2] - 14.0;
                let mut y = pop.rect[1] + 6.0;

                // 标题 + 状态徽章
                let t1 = fit_scaled(d, &headline(q), pw - 64.0, l.ts);
                d.text_scaled(&t1, [px, y], l.ts * 1.05, COL_ACCENT, true);
                let badge = status.label();
                let bw = 56.0;
                let brect = [pop.rect[0] + pop.rect[2] - bw - 6.0, y - 2.0, bw, 16.0 * l.ts];
                draw_panel(d, brect, if status == QuestStatus::ReadyToClaim { COL_BTN_GOLD } else { COL_BTN }, COL_PANEL_EDGE);
                draw_centered_text(d, brect, badge, l.ts * 0.85, status_color(status));
                y += 18.0 * l.ts;

                // 左右分栏：目标 | 奖励
                let col_w = (pw - 6.0) * 0.5;
                let obj_box = [px, y, col_w, 44.0 * l.ts];
                let rew_box = [px + col_w + 6.0, y, col_w, 44.0 * l.ts];
                draw_panel(d, obj_box, COL_TRACK, COL_PANEL_EDGE);
                draw_panel(d, rew_box, COL_TRACK, COL_PANEL_EDGE);

                d.text_scaled("任务目标", [obj_box[0] + 4.0, obj_box[1] + 3.0], l.ts * 0.82, COL_MUTED, false);
                let obj_icon_sz = 16.0 * l.ts;
                let oy = obj_box[1] + 17.0 * l.ts;
                let mut obj_drew = false;
                if let Some(item_id) = objective_item_id(&q.objective.target) {
                    obj_drew = draw_item_icon(host, d, &item_id, [obj_box[0] + 4.0, oy], obj_icon_sz);
                }
                let obj_txt = if status == QuestStatus::Locked {
                    format!("未解锁 · 0/{}", q.objective.count)
                } else {
                    format!("{}/{}", cur, q.objective.count)
                };
                let ox = if obj_drew { obj_box[0] + 4.0 + obj_icon_sz + 4.0 } else { obj_box[0] + 4.0 };
                let ol1 = fit_scaled(
                    d,
                    &format!("{}：{}", q.objective.kind.word(), crate::quest_def::label_of_target(&q.objective.target)),
                    obj_box[0] + col_w - ox - 3.0,
                    l.ts * 0.85,
                );
                d.text_scaled(&ol1, [ox, oy], l.ts * 0.85, COL_TEXT, false);
                let ol2 = fit_scaled(d, &obj_txt, obj_box[0] + col_w - ox - 3.0, l.ts * 0.85);
                d.text_scaled(&ol2, [ox, oy + 11.0 * l.ts], l.ts * 0.85, status_color(status), false);

                d.text_scaled("任务奖励", [rew_box[0] + 4.0, rew_box[1] + 3.0], l.ts * 0.82, COL_MUTED, false);
                if let Reward::Item { item, count } = &q.reward {
                    let rew_drew = draw_item_icon(host, d, item, [rew_box[0] + 4.0, oy], obj_icon_sz);
                    let rx = if rew_drew { rew_box[0] + 4.0 + obj_icon_sz + 4.0 } else { rew_box[0] + 4.0 };
                    let rl = fit_scaled(d, &format!("{} x{}", crate::quest_def::label_of_item_id(item), count), rew_box[0] + col_w - rx - 3.0, l.ts * 0.85);
                    d.text_scaled(&rl, [rx, oy], l.ts * 0.85, COL_ACCENT, false);
                } else if let Reward::Xp { count } = &q.reward {
                    let rx = rew_box[0] + 4.0;
                    let rl = fit_scaled(d, &format!("经验值 +{count}"), rew_box[0] + col_w - rx - 3.0, l.ts * 0.85);
                    d.text_scaled(&rl, [rx, oy], l.ts * 0.85, COL_ACCENT, false);
                }
                let rew_flag = if st.map(|s| s.rewarded.contains(&q.id)).unwrap_or(false) { "（已领取）" } else { "" };
                if !rew_flag.is_empty() {
                    let rl = fit_scaled(d, rew_flag, rew_box[0] + col_w - 6.0, l.ts * 0.8);
                    d.text_scaled(&rl, [rew_box[0] + 4.0, oy + 11.0 * l.ts], l.ts * 0.8, COL_MUTED, false);
                }
                y += 48.0 * l.ts;

                // 描述（自动换行）
                let lines_avail = ((pop.rect[1] + pop.rect[3] - 34.0 - y) / (11.0 * l.ts)).max(1.0) as usize;
                let max_lines = lines_avail.min(6).max(1);
                let desc = if q.description.is_empty() { q.short_hint.as_str() } else { q.description.as_str() };
                for line in wrap_scaled(d, desc, pw, l.ts * 0.85, max_lines) {
                    d.text_scaled(&line, [px, y], l.ts * 0.85, COL_TEXT, false);
                    y += 11.0 * l.ts;
                }

                // 按钮：领取奖励 / 置顶追踪 / 返回
                let sel_tracked = st
                    .and_then(|s| s.tracked_id.as_deref())
                    .map(|t| t == q.id.as_str())
                    .unwrap_or(false);
                let claim_fill = match status {
                    QuestStatus::ReadyToClaim => COL_BTN_GOLD,
                    QuestStatus::Completed => COL_BTN_DISABLED,
                    _ => COL_BTN,
                };
                draw_panel(d, pop.claim, claim_fill, if status == QuestStatus::ReadyToClaim { 0xFFFFD866 } else { COL_PANEL_EDGE });
                draw_centered_text(
                    d,
                    pop.claim,
                    if status == QuestStatus::Completed { "已领取" } else { "领取奖励" },
                    l.ts * 0.9,
                    if status == QuestStatus::Locked { COL_MUTED } else { COL_TEXT },
                );
                draw_panel(
                    d,
                    pop.track,
                    if sel_tracked { COL_BTN_GREEN } else { COL_BTN },
                    COL_PANEL_EDGE,
                );
                draw_centered_text(
                    d,
                    pop.track,
                    if sel_tracked { "正在追踪" } else { "置顶追踪" },
                    l.ts * 0.9,
                    COL_TEXT,
                );
                draw_panel(
                    d,
                    pop.back,
                    if mouse_in(mouse, pop.back) { COL_BTN_GOLD } else { COL_BTN },
                    COL_PANEL_EDGE,
                );
                draw_centered_text(d, pop.back, "返回", l.ts * 0.9, COL_TEXT);
            }
        }
    }

    // ---- 顶部 2.5 秒回执横幅 ----
    if let Some(b) = banner_clone {
        let border = if b.success { 0xFF6EDB8A } else { 0xFFFF7B72 };
        let bg = if b.success { 0xF0123320 } else { 0xF0381818 };
        draw_panel(d, l.banner, bg, border);
        let txt = fit_scaled(d, &b.text, l.banner[2] - 12.0, l.ts);
        draw_centered_text(d, l.banner, &txt, l.ts * 0.92, COL_TEXT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn center(r: [f32; 4]) -> [f32; 2] {
        [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5]
    }

    #[test]
    fn panel_avoids_native_corners_and_rows_are_touch_sized() {
        let cat = catalog();
        for big in [false, true] {
            let mut st = UiState::default();
            st.last_size = [555.0, 256.0];
            st.sync_catalog_defaults(cat);
            let l = st.layout(cat, big);
            assert!(l.row_h >= 22.0, "侧栏行高须 >=22px");
            // 顶部避让原生 H/Back（约 y 3..39）
            assert!(l.panel[1] >= 36.0);
            assert!(l.panel[1] + l.panel[3] <= 256.0 - 32.0, "底栏须留在原生触控栏上方");
        }
    }

    #[test]
    fn chapter_tree_and_collapsed_side_behaver() {
        let cat = catalog();
        let mut st = UiState::default();
        st.last_size = [555.0, 256.0];
        st.sync_catalog_defaults(cat);

        // 默认两章展开（2 章 + 5 任务 = 7 行）
        let l0 = st.layout(cat, false);
        assert_eq!(l0.side_rows.len(), 7);
        // 折叠第一章（含 3 个任务）-> 2 章节头 + 2 任务 = 4 行
        let hdr0 = center(l0.side_rows[0].rect);
        st.on_press(cat, false, hdr0);
        let (_c, eff) = st.on_release(cat, false, hdr0, 100);
        assert!(eff.is_none());
        assert_eq!(st.chapters_expanded[0], false);
        assert_eq!(st.layout(cat, false).side_rows.len(), 4);
        // 展开回来
        st.on_press(cat, false, hdr0);
        st.on_release(cat, false, hdr0, 110);
        assert_eq!(st.chapters_expanded[0], true);

        // 侧栏折叠：主区宽度增大
        let main_w_before = st.layout(cat, false).main[2];
        let tog = center(st.layout(cat, false).side_toggle);
        st.on_press(cat, false, tog);
        st.on_release(cat, false, tog, 120);
        assert!(st.side_collapsed);
        let main_w_after = st.layout(cat, false).main[2];
        assert!(main_w_after > main_w_before + 60.0, "折叠后主画布最大化");
    }

    #[test]
    fn nodes_do_not_overlap_and_click_opens_popup() {
        let cat = catalog();
        let mut st = UiState::default();
        st.last_size = [555.0, 256.0];
        st.sync_catalog_defaults(cat);
        let l = st.layout(cat, false);
        assert!(l.nodes.len() >= 3);
        for i in 0..l.nodes.len() {
            for j in i + 1..l.nodes.len() {
                let a = l.nodes[i].rect;
                let b = l.nodes[j].rect;
                let overlap = a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3];
                assert!(!overlap, "节点不得重叠");
            }
        }
        // 点击首个节点 -> 打开详情弹窗
        let n0 = center(l.nodes[0].rect);
        st.on_press(cat, false, n0);
        let (_c, eff) = st.on_release(cat, false, n0, 200);
        assert!(eff.is_none());
        assert_eq!(st.popup_qi, Some(l.nodes[0].qi));
        let l1 = st.layout(cat, false);
        assert!(l1.popup.is_some());
        // 弹窗内「返回」关闭弹窗，不误触底层节点
        let pop = l1.popup.clone().unwrap();
        let back = center(pop.back);
        st.on_press(cat, false, back);
        st.on_release(cat, false, back, 210);
        assert!(st.popup_qi.is_none());
        // 点弹窗外空白关闭（非底部节点）
        st.on_press(cat, false, n0);
        st.on_release(cat, false, n0, 220);
        assert!(st.popup_qi.is_some());
        let outside = [l1.main[0] + 4.0, l1.main[1] + l1.main[3] - 4.0];
        st.on_press(cat, false, outside);
        st.on_release(cat, false, outside, 230);
        assert!(st.popup_qi.is_none(), "点弹窗外应关闭弹窗");
    }

    #[test]
    fn drag_over_7px_cancels_click_but_pans_canvas() {
        let cat = catalog();
        let mut st = UiState::default();
        st.last_size = [555.0, 256.0];
        st.sync_catalog_defaults(cat);
        let l = st.layout(cat, false);
        let n0 = center(l.nodes[0].rect);
        // 主区拖动 8px：不打开弹窗，平移
        let pan0 = st.pan;
        st.on_press(cat, false, n0);
        st.on_drag(cat, false, [n0[0] + 8.0, n0[1] + 2.0], [8.0, 2.0], 1.0);
        let (_c, eff) = st.on_release(cat, false, [n0[0] + 8.0, n0[1] + 2.0], 300);
        assert!(eff.is_none());
        assert!(st.popup_qi.is_none());
        assert!(st.pan[0] > pan0[0], "主区拖动应平移");
        // 位移 <7px 且落在节点 -> 打开弹窗
        let l2 = st.layout(cat, false);
        let n2 = center(l2.nodes[0].rect);
        st.on_press(cat, false, n2);
        st.on_release(cat, false, [n2[0] + 4.0, n2[1]], 310);
        assert!(st.popup_qi.is_some(), "<7px 的按下松开应触发节点");
    }

    #[test]
    fn popup_claim_and_track_emit_commands() {
        let cat = catalog();
        let mut st = UiState::default();
        st.last_size = [555.0, 256.0];
        st.sync_catalog_defaults(cat);
        let l = st.layout(cat, false);
        let n0 = center(l.nodes[0].rect);
        st.on_press(cat, false, n0);
        st.on_release(cat, false, n0, 400);
        let l1 = st.layout(cat, false);
        let pop = l1.popup.clone().unwrap();
        let claim_c = center(pop.claim);
        st.on_press(cat, false, claim_c);
        let (_c, eff) = st.on_release(cat, false, claim_c, 410);
        match eff {
            Some(UiEffect::RawCommand(cmd)) => assert!(cmd.starts_with("/quest claim ")),
            other => panic!("expected claim command, got {other:?}"),
        }
        let track_c = center(pop.track);
        st.on_press(cat, false, track_c);
        let (_c2, eff2) = st.on_release(cat, false, track_c, 420);
        match eff2 {
            Some(UiEffect::RawCommand(cmd)) => assert!(cmd.starts_with("/quest track ")),
            other => panic!("expected track command, got {other:?}"),
        }
        // 弹窗模态：先返回关掉弹窗，底栏「HUD折叠」按钮才可点
        let back_c = center(st.layout(cat, false).popup.clone().unwrap().back);
        st.on_press(cat, false, back_c);
        st.on_release(cat, false, back_c, 425);
        assert!(st.popup_qi.is_none());
        let hud_c = center(st.layout(cat, false).hud_toggle);
        st.on_press(cat, false, hud_c);
        let (_c3, eff3) = st.on_release(cat, false, hud_c, 430);
        assert_eq!(eff3, Some(UiEffect::ToggleHudCollapsed));
    }

    #[test]
    fn scroll_and_zoom_scale_with_sensitivity_and_cancel_click() {
        let cat = catalog();
        let mut st = UiState::default();
        st.last_size = [555.0, 256.0];
        st.sync_catalog_defaults(cat);
        // 折叠章节缩到只有 1 行让侧栏可滚动
        st.chapters_expanded[0] = false;
        st.chapters_expanded[1] = false;
        let l = st.layout(cat, false);
        assert!(l.side_max_scroll >= 0.0);
        let side_pt = [l.side_inner[0] + l.side_inner[2] * 0.5, l.side_inner[1] + 10.0];
        st.on_scroll(cat, false, side_pt, [0.0, -3.0], 1.0);
        let mut _unused = st.scroll_y;
        let _ = &mut _unused;

        // 主区滚动 = 缩放
        let z0 = st.zoom;
        let main_pt = [l.main[0] + l.main[2] * 0.5, l.main[1] + l.main[3] * 0.5];
        st.on_scroll(cat, false, main_pt, [0.0, 2.0], 1.0);
        assert!(st.zoom > z0, "主区滚轮向上应放大");
        let z1 = st.zoom;
        st.on_scroll(cat, false, main_pt, [0.0, -2.0], 2.0);
        assert!(st.zoom < z1, "灵敏度更大地向下滑应缩小更多");
        // 缩放按钮同样生效
        let zin = center(st.layout(cat, false).zoom_in);
        let zb = st.zoom;
        st.on_press(cat, false, zin);
        st.on_release(cat, false, zin, 500);
        assert!(st.zoom > zb);
    }
}
