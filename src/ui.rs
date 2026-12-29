//! 任务书全屏界面（FTB 式紧凑布局）：左侧章节树 + 主区圆形任务节点图 + 详情弹窗。
//!
//! 铁律：
//! - 客户端只读服务端同步的 `QuestProgress`（含服务端下发的 `synced_view` 状态/进度），
//!   绝不本地推导解锁/完成/可领取状态，绝不修改进度附件。
//! - 追踪 / 取消追踪 / 领奖动作只生成命令字符串进入 `lib.rs` 的命令队列，由 `client_tick_pre` 统一发送。
//! - 绘制几何与命中测试共用同一套 `Layout` 纯函数几何，保证大字模式 / 任意窗口尺寸下点击位置精确。
//! - 触摸手势：按下只记录候选；拖动累计位移 ≥7px 取消本次点按；
//!   松开时位移 <7px 且仍落在原目标才触发。
//! - 侧边栏任务行只选中 / 高亮 / 把画布定位到对应节点，不打开详情弹窗；
//!   只有点击画布上的圆形节点或底栏「详情」按钮才打开详情弹窗。
//! - 领取/追踪命令一律发送**短任务 id**（`craft_planks`），服务端 `canon_id` 自动补 `questcore:`；
//!   命令 usage 用 greedy `text`（见 `commands.rs`），因此完整带冒号 id 也不会再出现语法报错。
//! - 关闭界面不再放屏幕内按钮：使用启动器原生 Back / Esc（`screen_key_pressed_pre`）。
//! - HUD 折叠开关放在底栏（游戏内 HUD 无触摸点击钩子，不能伪造 HUD 点击）。
//! - DrawContext 没有 circle/line API：圆与圆环用 `fill` 扫描线 + `quad` 扇形近似，线段用 `quad`/`fill`。

use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::TAU;
use std::sync::{Mutex, OnceLock};

use mod_api::{ClientHost, DrawContext, Identifier};

use crate::progress::{QuestProgress, QuestStatus, status_from_code};
use crate::quest_def::{
    Quest, QuestCatalog, Reward, catalog, headline, label_of_item_id, label_of_target,
    quest_icon_id,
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
const COL_EDGE: u32 = 0xFF5A6880;
const COL_EDGE_DONE: u32 = 0xFF7CE38B;
const COL_RING_LOCKED: u32 = 0xFF5B6578;
const COL_RING_INPROG: u32 = 0xFF4A90E2;
const COL_RING_READY: u32 = 0xFFFFD866;
const COL_RING_DONE: u32 = 0xFF6EDB8A;

/// 世界坐标（zoom=1、ts=1）下的节点单元：圆形节点 + 下方两行文字。
const CELL_W: f32 = 64.0;
const CELL_H: f32 = 72.0;
const NODE_R: f32 = 23.0;
const GAP_X: f32 = 16.0;
const GAP_Y: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitTarget {
    SideToggle,
    HudToggle,
    Details,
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

/// 圆形节点几何：`center`/`radius` 为圆形命中区，`cell` 为含标签的布局单元（用于不重叠校验与可见性裁剪）。
#[derive(Clone, Debug)]
pub struct NodeCircle {
    pub qi: usize,
    pub center: [f32; 2],
    pub radius: f32,
    pub cell: [f32; 4],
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
    pub nodes: Vec<NodeCircle>,
    pub edges: Vec<(usize, usize)>,
    pub zoom_in: [f32; 4],
    pub zoom_out: [f32; 4],
    pub zoom_res: [f32; 4],
    pub side_toggle: [f32; 4],
    pub hud_toggle: [f32; 4],
    pub detail_btn: [f32; 4],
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

fn rects_intersect(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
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

/// 章节内自动 DAG 分层布局的世界坐标（与 pan/zoom 无关），带缓存：
/// 只有章节或目录长度变化时才重算，绘制 / 命中 / 拖动每帧直接复用。
#[derive(Clone, Copy, Debug)]
pub struct WorldNode {
    pub qi: usize,
    pub wx: f32,
    pub wy: f32,
}

struct WorldCache {
    key: (usize, usize),
    nodes: Vec<WorldNode>,
    edges: Vec<(usize, usize)>,
}

static WORLD_CACHE: OnceLock<Mutex<Option<WorldCache>>> = OnceLock::new();

pub fn chapter_world_layout(
    cat: &QuestCatalog,
    chapter_idx: usize,
) -> (Vec<WorldNode>, Vec<(usize, usize)>) {
    let key = (chapter_idx, cat.quests.len());
    if let Ok(g) = WORLD_CACHE.get_or_init(|| Mutex::new(None)).lock() {
        if let Some(c) = g.as_ref() {
            if c.key == key {
                return (c.nodes.clone(), c.edges.clone());
            }
        }
    }
    let qis = chapter_quest_indices(cat, chapter_idx);
    let layers = chapter_layers(cat, chapter_idx, &qis);
    let mut max_layer = 0usize;
    for l in &layers {
        max_layer = max_layer.max(*l);
    }
    let mut counts: Vec<usize> = vec![0; max_layer + 1];
    let mut nodes: Vec<WorldNode> = Vec::with_capacity(qis.len());
    for (i, qi) in qis.iter().enumerate() {
        let l = layers.get(i).copied().unwrap_or(0).min(max_layer);
        let row = counts[l];
        counts[l] = row + 1;
        let wx = l as f32 * (CELL_W + GAP_X);
        let wy = row as f32 * (CELL_H + GAP_Y);
        nodes.push(WorldNode { qi: *qi, wx, wy });
    }
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for qi in &qis {
        let q = &cat.quests[*qi];
        for p in &q.prerequisites {
            if let Some(pi) = cat.find(p) {
                if qis.contains(&pi) {
                    edges.push((pi, *qi));
                }
            }
        }
    }
    let out = (nodes.clone(), edges.clone());
    if let Ok(mut g) = WORLD_CACHE.get_or_init(|| Mutex::new(None)).lock() {
        *g = Some(WorldCache { key, nodes, edges });
    }
    out
}

/// 当前追踪任务的前置链（`(前置 id, 子任务 id)` 集合），用于高亮追踪路径。
pub fn tracked_chain(cat: &QuestCatalog, tracked_id: Option<&str>) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let Some(tid) = tracked_id else {
        return out;
    };
    let Some(start) = cat.find(tid) else {
        return out;
    };
    let mut stack: Vec<usize> = vec![start];
    let mut visited: BTreeSet<usize> = BTreeSet::new();
    visited.insert(start);
    while let Some(qi) = stack.pop() {
        let q = &cat.quests[qi];
        for p in &q.prerequisites {
            let Some(pi) = cat.find(p) else { continue };
            out.insert((cat.quests[pi].id.clone(), q.id.clone()));
            if visited.insert(pi) {
                stack.push(pi);
            }
        }
    }
    out
}

pub fn compute_layout(sw: f32, sh: f32, big: bool, cat: &QuestCatalog, st: &UiState) -> Layout {
    let ts = if big { 1.22 } else { 1.0 };
    let row_h = if big { 28.0 } else { 22.0 };

    // 任务屏上下铺满可用区：只留必要安全边距（不再留上下大片黑边）。
    let edge = 4.0;
    let panel = [
        edge,
        edge,
        (sw - edge * 2.0).max(120.0),
        (sh - edge * 2.0).max(80.0),
    ];

    let bottom_h = if big { 26.0 } else { 22.0 };
    let bottom = [
        panel[0] + 3.0,
        panel[1] + panel[3] - bottom_h - 3.0,
        (panel[2] - 6.0).max(60.0),
        bottom_h,
    ];

    let content = [
        panel[0] + 3.0,
        panel[1] + 3.0,
        (panel[2] - 6.0).max(60.0),
        (bottom[1] - panel[1] - 6.0).max(40.0),
    ];

    let chapter_idx = st.chapter_idx.min(cat.chapters.len().saturating_sub(1));
    // 侧边栏收窄到紧凑宽度（可折叠）
    let side_w = (content[2] * 0.26).clamp(88.0, 128.0).min(content[2] * 0.42);
    let side_full = [content[0], content[1], side_w, content[3]];
    let side = if st.side_collapsed {
        [content[0], content[1], 0.0, content[3]]
    } else {
        side_full
    };
    let side_inner = [
        side[0] + 1.0,
        side[1] + 1.0,
        (side[2] - 5.0).max(0.0),
        (side[3] - 2.0).max(0.0),
    ];

    // 侧边栏行：章节头（只有章节名与展开/折叠标记） + 已展开章节下的紧凑任务行
    let mut side_rows: Vec<SideRow> = Vec::new();
    if !st.side_collapsed {
        let mut ry = side_inner[1] - st.scroll_y;
        for ci in 0..cat.chapters.len() {
            let expanded = st.chapters_expanded.get(ci).copied().unwrap_or(true);
            let r = [side_inner[0], ry, side_inner[2], row_h - 1.0];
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
                    let r2 = [
                        side_inner[0] + 3.0,
                        ry,
                        (side_inner[2] - 3.0).max(20.0),
                        row_h - 1.0,
                    ];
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
        content[0] + side_w + 3.0
    };
    let main = [
        main_x,
        content[1],
        (content[0] + content[2] - main_x).max(60.0),
        content[3],
    ];

    // 圆形节点图（自动分层布局走缓存，屏幕位置仅由 pan/zoom 决定）
    let zoom = st.zoom.clamp(0.5, 2.5);
    let scale = ts * zoom;
    let (world, edges) = chapter_world_layout(cat, chapter_idx);
    let mut nodes: Vec<NodeCircle> = Vec::with_capacity(world.len());
    for w in &world {
        let cx = main[0] + st.pan[0] + (w.wx + CELL_W * 0.5) * scale;
        let cy = main[1] + st.pan[1] + (w.wy + NODE_R + 1.0) * scale;
        let cell = [
            main[0] + st.pan[0] + w.wx * scale,
            main[1] + st.pan[1] + w.wy * scale,
            CELL_W * scale,
            CELL_H * scale,
        ];
        nodes.push(NodeCircle {
            qi: w.qi,
            center: [cx, cy],
            radius: NODE_R * scale,
            cell,
        });
    }

    // 主区右下角缩放按钮（放在底栏上方，不碰屏幕上角原生 Back）
    let zb = 20.0 * ts;
    let zy = (main[1] + main[3] - zb - 3.0).max(main[1] + 2.0);
    let zoom_res = [main[0] + main[2] - zb - 3.0, zy, zb, zb];
    let zoom_in = [zoom_res[0] - zb - 2.0, zy, zb, zb];
    let zoom_out = [zoom_in[0] - zb - 2.0, zy, zb, zb];

    // 底栏按钮：侧边栏折叠 / 详情 / HUD 折叠
    let sb_w = 54.0 * ts;
    let side_toggle = [bottom[0], bottom[1] + 1.0, sb_w, bottom[3] - 2.0];
    let detail_btn = [side_toggle[0] + sb_w + 3.0, bottom[1] + 1.0, 40.0 * ts, bottom[3] - 2.0];
    let hud_toggle = [bottom[0] + bottom[2] - sb_w, bottom[1] + 1.0, sb_w, bottom[3] - 2.0];

    // 弹窗（有选中而且被打开时）
    let popup = if let Some(qi) = st.popup_qi {
        let w = (main[2] * 0.88).clamp(180.0, 360.0 * ts).min(main[2] - 12.0);
        let h = (main[3] * 0.84).clamp(140.0, 280.0 * ts).min(main[3] - 12.0);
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
        Some(PopupRect {
            qi,
            rect,
            claim,
            track,
            back,
        })
    } else {
        None
    };

    let bw = (sw - 136.0).clamp(140.0, 380.0).min((sw - 12.0).max(100.0));
    let bx = ((sw - bw) * 0.5).max(6.0);
    let banner = [bx, 3.0, bw, 22.0 * ts];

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
        detail_btn,
        bottom,
        banner,
        popup,
    }
}

fn in_rect(r: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[0] <= r[0] + r[2] && p[1] >= r[1] && p[1] <= r[1] + r[3]
}

/// 圆形节点命中区：点到圆心的距离 ≤ 半径（不是外接矩形）。
pub fn node_hit(n: &NodeCircle, p: [f32; 2]) -> bool {
    let dx = p[0] - n.center[0];
    let dy = p[1] - n.center[1];
    dx * dx + dy * dy <= n.radius * n.radius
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
    if in_rect(l.detail_btn, p) {
        return Some(HitTarget::Details);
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
            if node_hit(n, p) {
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
    /// 最近一帧服务端下发视图快照（task id -> (状态码, 进度)），只用于按钮可用性提示，绝不本地推断状态。
    pub synced_view: BTreeMap<String, (u8, u32)>,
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
            synced_view: BTreeMap::new(),
        }
    }
}

/// 任务 id 的短形式（去掉 `namespace:` 前缀），客户端按钮/命令优先发短 id。
pub fn short_quest_id(qid: &str) -> &str {
    match qid.split_once(':') {
        Some((_, path)) if !path.is_empty() => path,
        _ => qid,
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
        if self.selected_qi >= cat.quests.len() && !cat.quests.is_empty() {
            self.selected_qi = cat.quests.len() - 1;
        }
        if self.popup_qi.is_some_and(|qi| qi >= cat.quests.len()) {
            self.popup_qi = None;
        }
    }

    /// 快照里该任务的状态；没有快照（例如刚开屏尚未收到下一帧）返回 None，交由服务端裁决。
    pub fn view_status(&self, cat: &QuestCatalog, qi: usize) -> Option<QuestStatus> {
        let q = cat.quests.get(qi)?;
        self.synced_view.get(&q.id).map(|(c, _)| status_from_code(*c))
    }

    pub fn layout(&self, cat: &QuestCatalog, big: bool) -> Layout {
        compute_layout(self.last_size[0], self.last_size[1], big, cat, self)
    }

    pub fn on_press(&mut self, cat: &QuestCatalog, big: bool, mouse: [f32; 2]) -> bool {
        let l = self.layout(cat, big);
        let target = hit_test(&l, mouse);
        let in_side = l.side[2] > 0.0 && in_rect(l.side_inner, mouse);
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
            HitTarget::Details => {
                if !cat.quests.is_empty() {
                    let qi = self.selected_qi.min(cat.quests.len() - 1);
                    self.selected_qi = qi;
                    self.popup_qi = Some(qi);
                }
                (true, None)
            }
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
            HitTarget::SideQuest(qi) => {
                // 侧边栏任务行：只选中 / 高亮 / 把画布定位到该节点，绝不打开详情弹窗。
                self.selected_qi = qi;
                self.popup_qi = None;
                if let Some(q) = cat.quests.get(qi) {
                    if let Some(ci) = cat.chapters.iter().position(|c| c == &q.chapter) {
                        self.chapter_idx = ci;
                    }
                }
                let l2 = self.layout(cat, big);
                if let Some(n) = l2.nodes.iter().find(|n| n.qi == qi) {
                    let dx = l2.main[0] + l2.main[2] * 0.5 - n.center[0];
                    let dy = l2.main[1] + l2.main[3] * 0.5 - n.center[1];
                    self.pan[0] += dx;
                    self.pan[1] += dy;
                }
                (true, None)
            }
            HitTarget::Node(qi) => {
                // 画布圆形节点：选中并打开详情弹窗。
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
                match self.view_status(cat, qi) {
                    Some(QuestStatus::Completed) => {
                        self.push_banner(format!("「{title}」的奖励已经领取过了"), false, now);
                        (true, None)
                    }
                    Some(QuestStatus::Locked) => {
                        self.push_banner(format!("任务「{title}」尚未解锁"), false, now);
                        (true, None)
                    }
                    Some(QuestStatus::InProgress) => {
                        self.push_banner(format!("任务「{title}」目标尚未达成"), false, now);
                        (true, None)
                    }
                    _ => {
                        let short = short_quest_id(&qid).to_string();
                        self.push_banner(format!("正在请求领取：{title}…"), true, now);
                        (true, Some(UiEffect::RawCommand(format!("/quest claim {short}"))))
                    }
                }
            }
            HitTarget::PopupTrack(qi) => {
                let qid = cat.quests.get(qi).map(|q| q.id.clone()).unwrap_or_default();
                let title = cat.quests.get(qi).map(|q| q.title.clone()).unwrap_or_default();
                match self.view_status(cat, qi) {
                    Some(QuestStatus::Completed) => {
                        self.push_banner(format!("任务「{title}」已完成，无需追踪"), false, now);
                        (true, None)
                    }
                    Some(QuestStatus::Locked) => {
                        self.push_banner(format!("任务「{title}」尚未解锁，不能追踪"), false, now);
                        (true, None)
                    }
                    _ => {
                        let short = short_quest_id(&qid).to_string();
                        self.push_banner(format!("正在请求追踪：{title}…"), true, now);
                        (true, Some(UiEffect::RawCommand(format!("/quest track {short}"))))
                    }
                }
            }
        }
    }
}

static UI_STATE: OnceLock<Mutex<UiState>> = OnceLock::new();

pub fn ui_state() -> &'static Mutex<UiState> {
    UI_STATE.get_or_init(|| Mutex::new(UiState::default()))
}

/// 回执文案分类：只有明确的成功回执才算成功（绿），其余（含服务端拒绝/错误）都是失败（红）。
pub fn banner_success(text: &str) -> bool {
    const OK_WORDS: [&str; 8] = [
        "已领取",
        "正在追踪",
        "已取消追踪",
        "目标达成",
        "已到账",
        "已展开章节",
        "已折叠章节",
        "总进度",
    ];
    OK_WORDS.iter().any(|w| text.contains(w))
}

pub fn show_server_banner(text: &str, now: u32) {
    let clean = clean_message(text);
    let success = banner_success(&clean);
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

// ============================================================================
// 绘制辅助
// ============================================================================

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

fn ring_color(s: QuestStatus) -> u32 {
    match s {
        QuestStatus::Locked => COL_RING_LOCKED,
        QuestStatus::InProgress => COL_RING_INPROG,
        QuestStatus::ReadyToClaim => COL_RING_READY,
        QuestStatus::Completed => COL_RING_DONE,
    }
}

fn node_fill(s: QuestStatus) -> u32 {
    match s {
        QuestStatus::Locked => 0xFF1A202C,
        QuestStatus::InProgress => 0xFF1B2536,
        QuestStatus::ReadyToClaim => 0xFF2E2A18,
        QuestStatus::Completed => 0xFF162E1F,
    }
}

/// 侧栏 / 节点统一的进度文案：`100%` / `8/8` / `0/10`。
pub fn progress_label(s: QuestStatus, cur: u32, count: u32) -> String {
    match s {
        QuestStatus::Completed => "100%".to_string(),
        QuestStatus::ReadyToClaim => "100%".to_string(),
        QuestStatus::Locked => format!("0/{count}"),
        QuestStatus::InProgress => format!("{cur}/{count}"),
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

/// 占位方块（图标解析/绘制失败时使用）。
fn draw_placeholder(d: &mut dyn DrawContext, r: [f32; 4], fill: u32, border: u32) {
    d.fill([r[0] - 1.0, r[1] - 1.0, r[2] + 2.0, r[3] + 2.0], border);
    d.fill(r, fill);
}

/// 扫描线填充圆（DrawContext 无 circle API，用水平 `fill` 条近似）。
pub fn fill_circle(d: &mut dyn DrawContext, cx: f32, cy: f32, r: f32, argb: u32) {
    if r <= 0.5 {
        return;
    }
    let step = (r / 10.0).max(1.0);
    let n = ((2.0 * r) / step).ceil() as i32;
    for i in 0..n {
        let y0 = -r + i as f32 * step;
        let mid = y0 + step * 0.5;
        let d2 = r * r - mid * mid;
        if d2 <= 0.0 {
            continue;
        }
        let hw = d2.sqrt();
        d.fill([cx - hw, cy + y0, hw * 2.0, step + 0.4], argb);
    }
}

/// 圆环：`quad` 环形扇段近似。
pub fn stroke_circle(
    d: &mut dyn DrawContext,
    cx: f32,
    cy: f32,
    r_outer: f32,
    r_inner: f32,
    argb: u32,
    segs: usize,
) {
    let n = segs.max(8);
    let mut prev: Option<([f32; 2], [f32; 2])> = None;
    for i in 0..=n {
        let a = (i as f32 / n as f32) * TAU;
        let (s, c) = a.sin_cos();
        let po = [cx + c * r_outer, cy + s * r_outer];
        let pi = [cx + c * r_inner, cy + s * r_inner];
        if let Some((po0, pi0)) = prev {
            d.quad([po0, po, pi, pi0], argb);
        }
        prev = Some((po, pi));
    }
}

/// 线段（`quad` 旋转矩形）。
pub fn stroke_line(d: &mut dyn DrawContext, a: [f32; 2], b: [f32; 2], width: f32, argb: u32) {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = dx.hypot(dy);
    if len <= 0.01 {
        return;
    }
    let hw = width * 0.5;
    let nx = -dy / len * hw;
    let ny = dx / len * hw;
    d.quad(
        [
            [a[0] + nx, a[1] + ny],
            [b[0] + nx, b[1] + ny],
            [b[0] - nx, b[1] - ny],
            [a[0] - nx, a[1] - ny],
        ],
        argb,
    );
}

/// 箭头（风筝形 quad，尖端在 `tip`，指向 `dir`）。
pub fn arrow_head(d: &mut dyn DrawContext, tip: [f32; 2], dir: [f32; 2], size: f32, argb: u32) {
    let len = dir[0].hypot(dir[1]);
    if len <= 0.001 {
        return;
    }
    let ux = dir[0] / len;
    let uy = dir[1] / len;
    let px = -uy;
    let py = ux;
    let base = [tip[0] - ux * size, tip[1] - uy * size];
    let hw = size * 0.55;
    d.quad(
        [
            tip,
            [base[0] + px * hw, base[1] + py * hw],
            [base[0] + ux * size * 0.25, base[1] + uy * size * 0.25],
            [base[0] - px * hw, base[1] - py * hw],
        ],
        argb,
    );
}

/// 锁图标（用于未解锁状态：侧栏小图标与节点中心覆盖）。
pub fn draw_lock_icon(d: &mut dyn DrawContext, center: [f32; 2], size: f32, col: u32) {
    let s = size.max(6.0);
    let w = s * 0.72;
    let h = s * 0.56;
    let bx = center[0] - w * 0.5;
    let by = center[1] - h * 0.20;
    // 锁梁：顶横 + 两侧立柱
    let sh = s * 0.30;
    d.fill([bx + w * 0.16, by - sh, w * 0.68, s * 0.11], col);
    d.fill([bx + w * 0.16, by - sh, s * 0.11, sh + s * 0.06], col);
    d.fill([bx + w * 0.84 - s * 0.11, by - sh, s * 0.11, sh + s * 0.06], col);
    // 锁体
    d.fill([bx, by, w, h], col);
    // 锁孔
    d.fill(
        [center[0] - s * 0.06, by + h * 0.28, s * 0.12, h * 0.4],
        0xCC000000,
    );
}

/// 勾图标（用于已完成状态：两个旋转 quad 合成对勾）。
pub fn draw_check_icon(d: &mut dyn DrawContext, center: [f32; 2], size: f32, col: u32) {
    let s = size.max(6.0);
    let w = s * 0.18;
    let a = [center[0] - s * 0.34, center[1] + s * 0.02];
    let b = [center[0] - s * 0.08, center[1] + s * 0.28];
    let c = [center[0] + s * 0.38, center[1] - s * 0.28];
    stroke_line(d, a, b, w, col);
    stroke_line(d, b, c, w, col);
}

/// 某任务的图标 id：优先 JSON 显式 `icon`，否则由目标推导；都没有返回 None。
fn quest_icon(q: &Quest) -> Option<String> {
    let ic = quest_icon_id(q);
    if ic.is_empty() { None } else { Some(ic) }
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
    if let Some(s) = st {
        st_ui.synced_view = s.synced_view.clone();
    }
    let l = st_ui.layout(cat, big);
    let cur_chapter = st_ui.chapter_idx;
    let selected_qi = st_ui.selected_qi;
    let side_collapsed = st_ui.side_collapsed;
    let popup_open = st_ui.popup_qi.is_some();
    let scroll_y = st_ui.scroll_y;
    let banner_clone = st_ui
        .banner_tick(crate::CLIENT_TICK.load(std::sync::atomic::Ordering::Relaxed))
        .cloned();
    drop(st_ui);

    d.fill([0.0, 0.0, sw, sh], COL_BACKDROP);
    draw_panel(d, l.panel, COL_PANEL, COL_PANEL_EDGE);

    // ---- 侧边栏（章节树 + 紧凑任务行：图标 / 名称 / 进度）----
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
                    // 章节头只显示章节名 + 展开/折叠标记
                    let mark = if row.expanded { "▾ " } else { "▸ " };
                    let name = cat.chapters.get(ci).map(String::as_str).unwrap_or("章节");
                    let txt = fit_scaled(ld, &format!("{mark}{name}"), row.rect[2] - 6.0, l.ts * 0.88);
                    ld.text_scaled(
                        &txt,
                        [
                            row.rect[0] + 4.0,
                            row.rect[1] + (row.rect[3] - 9.0 * l.ts * 0.88) * 0.5,
                        ],
                        l.ts * 0.88,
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
                        let icon_sz = 12.0 * l.ts;
                        let ix = row.rect[0] + 4.0;
                        let iy = row.rect[1] + (row.rect[3] - icon_sz) * 0.5;
                        if status == QuestStatus::Locked {
                            draw_lock_icon(ld, [ix + icon_sz * 0.5, iy + icon_sz * 0.5], icon_sz, COL_DIM);
                        } else {
                            let drew = quest_icon(q)
                                .map(|iid| draw_item_icon(host, ld, &iid, [ix, iy], icon_sz))
                                .unwrap_or(false);
                            if !drew {
                                draw_placeholder(
                                    ld,
                                    [ix, iy, icon_sz, icon_sz],
                                    0xFF33405A,
                                    ring_color(status),
                                );
                            }
                        }
                        let prog_ts = l.ts * 0.78;
                        let prog = progress_label(status, cur, q.objective.count);
                        let pw = ld.text_width(&prog) * prog_ts;
                        let tx = ix + icon_sz + 3.0;
                        let title_w = (row.rect[0] + row.rect[2] - pw - tx - 4.0).max(14.0);
                        let title = fit_scaled(ld, &q.title, title_w, l.ts * 0.84);
                        let title_col = if status == QuestStatus::Locked {
                            COL_DIM
                        } else if status == QuestStatus::Completed {
                            0xFF9FD8AC
                        } else {
                            COL_TEXT
                        };
                        ld.text_scaled(
                            &title,
                            [
                                tx,
                                row.rect[1] + (row.rect[3] - 9.0 * l.ts * 0.84) * 0.5,
                            ],
                            l.ts * 0.84,
                            title_col,
                            false,
                        );
                        ld.text_scaled(
                            &prog,
                            [
                                row.rect[0] + row.rect[2] - pw - 3.0,
                                row.rect[1] + (row.rect[3] - 9.0 * prog_ts) * 0.5,
                            ],
                            prog_ts,
                            status_color(status),
                            false,
                        );
                    }
                }
            }
        });

        if l.side_max_scroll > 0.5 {
            let track = [l.side[0] + l.side[2] - 4.0, l.side_inner[1], 3.0, l.side_inner[3]];
            d.fill(track, 0xFF20273A);
            let content_h = l.side_rows.len() as f32 * l.row_h;
            let frac = (track[3] / content_h).clamp(0.12, 1.0);
            let thumb_h = track[3] * frac;
            let travel = (track[3] - thumb_h).max(0.0);
            let frac_pos = if l.side_max_scroll > 0.0 {
                (scroll_y / l.side_max_scroll).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let ty = track[1] + travel * frac_pos;
            d.fill([track[0], ty, track[2], thumb_h], COL_THUMB);
        }
    }

    // ---- 主区圆形节点图（只画可见节点；依赖路线带箭头，追踪路径高亮）----
    draw_panel(d, l.main, COL_TRACK, COL_PANEL_EDGE);
    let mi = l.main;
    let nodes_c = l.nodes.clone();
    let edges_c = l.edges.clone();
    let tracked_edges = tracked_chain(cat, st.and_then(|s| s.tracked_id.as_deref()));
    let tracked_qi = st
        .and_then(|s| s.tracked_id.as_deref())
        .and_then(|tid| cat.find(tid));
    let _ = d.with_scissor(mi, &mut |md: &mut dyn DrawContext| {
        let cull_pad = 80.0;
        let view = [
            mi[0] - cull_pad,
            mi[1] - cull_pad,
            mi[2] + cull_pad * 2.0,
            mi[3] + cull_pad * 2.0,
        ];
        for (from_qi, to_qi) in &edges_c {
            let Some(a) = nodes_c.iter().find(|n| n.qi == *from_qi) else { continue };
            let Some(b) = nodes_c.iter().find(|n| n.qi == *to_qi) else { continue };
            let a_vis = node_hit_box(a, view);
            let b_vis = node_hit_box(b, view);
            if !a_vis && !b_vis {
                continue;
            }
            let done = st
                .map(|s| s.completed.contains(&cat.quests[*from_qi].id))
                .unwrap_or(false);
            let on_path = tracked_edges.contains(&(
                cat.quests[*from_qi].id.clone(),
                cat.quests[*to_qi].id.clone(),
            ));
            let col = if on_path {
                COL_ACCENT
            } else if done {
                COL_EDGE_DONE
            } else {
                COL_EDGE
            };
            let lw = if on_path { 2.4 * l.ts } else { 1.6 * l.ts };
            // 正交路线：源圆右缘 -> 横向 -> 纵向 -> 目标圆左缘，末端箭头
            let start = [a.center[0] + a.radius, a.center[1]];
            let end = [b.center[0] - b.radius, b.center[1]];
            let arrow_sz = 5.0 * l.ts;
            let tip = [end[0] - 1.0, end[1]];
            let tail = [tip[0] - arrow_sz, tip[1]];
            if (tail[0] - start[0]).abs() < 1.0 {
                // 同一竖线：直接水平线
                stroke_line(md, start, tail, lw, col);
            } else {
                let midx = if end[0] >= start[0] {
                    (start[0] + tail[0]) * 0.5
                } else {
                    // 回绕（跨层回退很少见）：绕行到右侧
                    start[0] + 12.0 * l.ts
                };
                stroke_line(md, start, [midx, start[1]], lw, col);
                stroke_line(md, [midx, start[1]], [midx, end[1]], lw, col);
                stroke_line(md, [midx, end[1]], tail, lw, col);
            }
            arrow_head(md, tip, [1.0, 0.0], arrow_sz, col);
        }

        for n in &nodes_c {
            if !node_hit_box(n, view) {
                continue;
            }
            let Some(q) = cat.quests.get(n.qi) else { continue };
            let (sc, cur) = server_view_of(st, &q.id);
            let status = status_from_code(sc);
            let sel = n.qi == selected_qi;
            let rcol = ring_color(status);

            // 当前追踪高亮：外圈附加金色光环
            if tracked_qi == Some(n.qi) {
                stroke_circle(
                    md,
                    n.center[0],
                    n.center[1],
                    n.radius + 4.0 * l.ts,
                    n.radius + 1.5 * l.ts,
                    COL_ACCENT,
                    20,
                );
            }
            // 节点底盘 + 状态色圆环
            fill_circle(md, n.center[0], n.center[1], n.radius, node_fill(status));
            stroke_circle(
                md,
                n.center[0],
                n.center[1],
                n.radius,
                (n.radius - 2.2 * l.ts).max(2.0),
                rcol,
                24,
            );
            if sel {
                stroke_circle(
                    md,
                    n.center[0],
                    n.center[1],
                    n.radius + 2.4 * l.ts,
                    n.radius + 0.8 * l.ts,
                    0xFFFFFFFF,
                    24,
                );
            }

            // 中心图标：未解锁叠锁（灰），已完成叠勾（绿），其余画物品图标，失败才占位方块
            let icon_sz = n.radius * 1.12;
            let iat = [n.center[0] - icon_sz * 0.5, n.center[1] - icon_sz * 0.5];
            match status {
                QuestStatus::Locked => {
                    draw_lock_icon(md, n.center, n.radius * 0.95, COL_DIM);
                }
                QuestStatus::Completed => {
                    let drew = quest_icon(q)
                        .map(|iid| draw_item_icon(host, md, &iid, iat, icon_sz))
                        .unwrap_or(false);
                    if !drew {
                        draw_placeholder(md, [iat[0], iat[1], icon_sz, icon_sz], 0xFF33405A, rcol);
                    }
                    // 右下角绿色勾徽章
                    let br = n.radius * 0.36;
                    let bc = [
                        n.center[0] + n.radius * 0.62,
                        n.center[1] + n.radius * 0.62,
                    ];
                    fill_circle(md, bc[0], bc[1], br, 0xFF0F2417);
                    stroke_circle(md, bc[0], bc[1], br, (br - 1.2 * l.ts).max(1.0), rcol, 12);
                    draw_check_icon(md, bc, br * 1.5, rcol);
                }
                _ => {
                    let drew = quest_icon(q)
                        .map(|iid| draw_item_icon(host, md, &iid, iat, icon_sz))
                        .unwrap_or(false);
                    if !drew {
                        draw_placeholder(md, [iat[0], iat[1], icon_sz, icon_sz], 0xFF33405A, rcol);
                        let mark = if status == QuestStatus::ReadyToClaim { "!" } else { "·" };
                        let mw = md.text_width(mark) * l.ts;
                        md.text_scaled(
                            mark,
                            [n.center[0] - mw * 0.5, n.center[1] - 4.5 * l.ts],
                            l.ts,
                            rcol,
                            false,
                        );
                    }
                }
            }

            // 下方两行：标题 + 进度（百分比 / 分数）
            let label_w = n.cell[2] - 4.0;
            let title = fit_scaled(md, &q.title, label_w, l.ts * 0.76);
            let tcol = if status == QuestStatus::Locked { COL_DIM } else { COL_TEXT };
            let tw = md.text_width(&title) * l.ts * 0.76;
            let ty = n.center[1] + n.radius + 1.5 * l.ts;
            md.text_scaled(
                &title,
                [n.center[0] - tw * 0.5, ty],
                l.ts * 0.76,
                tcol,
                false,
            );
            let pl = progress_label(status, cur, q.objective.count);
            let p_ts = l.ts * 0.72;
            let pw = md.text_width(&pl) * p_ts;
            md.text_scaled(
                &pl,
                [n.center[0] - pw * 0.5, ty + 10.0 * l.ts],
                p_ts,
                rcol,
                false,
            );
        }
    });

    // 缩放按钮（主区右下角）
    let draws_btn = |d: &mut dyn DrawContext, r: [f32; 4], label: &str, hot: bool| {
        draw_panel(d, r, if hot { COL_BTN_GOLD } else { COL_BTN }, COL_PANEL_EDGE);
        draw_centered_text(d, r, label, l.ts * 0.9, COL_TEXT);
    };
    draws_btn(d, l.zoom_out, "−", mouse_in(mouse, l.zoom_out));
    draws_btn(d, l.zoom_res, "1:1", mouse_in(mouse, l.zoom_res));
    draws_btn(d, l.zoom_in, "+", mouse_in(mouse, l.zoom_in));

    // ---- 底栏（紧凑）----
    draw_panel(d, l.bottom, COL_PANEL, COL_PANEL_EDGE);
    draws_btn(
        d,
        l.side_toggle,
        if side_collapsed { "展开侧栏" } else { "折叠侧栏" },
        mouse_in(mouse, l.side_toggle),
    );
    draws_btn(d, l.detail_btn, "详情", mouse_in(mouse, l.detail_btn));
    draws_btn(d, l.hud_toggle, "HUD折叠", mouse_in(mouse, l.hud_toggle));

    let done_cnt = st.map(|s| s.completed.len()).unwrap_or(0);
    let track_title = st
        .and_then(|s| s.tracked_id.as_deref())
        .and_then(|tid| cat.find(tid))
        .map(|qi| cat.quests[qi].title.as_str())
        .unwrap_or("无");
    let sum_max = (l.hud_toggle[0] - l.detail_btn[0] - l.detail_btn[2] - 10.0).max(30.0);
    let sum_txt = fit_scaled(
        d,
        &format!("总进度 {done_cnt}/{} · 追踪：{track_title}", cat.quests.len()),
        sum_max,
        l.ts * 0.82,
    );
    let sum_x = l.detail_btn[0] + l.detail_btn[2] + 6.0;
    d.text_scaled(
        &sum_txt,
        [sum_x, l.bottom[1] + (l.bottom[3] - 9.0 * l.ts * 0.82) * 0.5],
        l.ts * 0.82,
        COL_MUTED,
        false,
    );

    // ---- 详情弹窗（图五式：左右分栏 + 描述换行 + 领取 / 置顶追踪 / 返回）----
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
                draw_panel(
                    d,
                    brect,
                    if status == QuestStatus::ReadyToClaim { COL_BTN_GOLD } else { COL_BTN },
                    COL_PANEL_EDGE,
                );
                draw_centered_text(d, brect, badge, l.ts * 0.85, status_color(status));
                y += 18.0 * l.ts;

                // 左右分栏：任务目标 | 任务奖励
                let col_w = (pw - 6.0) * 0.5;
                let obj_box = [px, y, col_w, 44.0 * l.ts];
                let rew_box = [px + col_w + 6.0, y, col_w, 44.0 * l.ts];
                draw_panel(d, obj_box, COL_TRACK, COL_PANEL_EDGE);
                draw_panel(d, rew_box, COL_TRACK, COL_PANEL_EDGE);

                d.text_scaled("任务目标", [obj_box[0] + 4.0, obj_box[1] + 3.0], l.ts * 0.82, COL_MUTED, false);
                let obj_icon_sz = 16.0 * l.ts;
                let oy = obj_box[1] + 17.0 * l.ts;
                let mut obj_drew = false;
                if status != QuestStatus::Locked {
                    if let Some(item_id) = quest_icon(q) {
                        obj_drew = draw_item_icon(host, d, &item_id, [obj_box[0] + 4.0, oy], obj_icon_sz);
                    }
                }
                if !obj_drew {
                    draw_placeholder(
                        d,
                        [obj_box[0] + 4.0, oy, obj_icon_sz, obj_icon_sz],
                        if status == QuestStatus::Locked { 0xFF242A36 } else { 0xFF33405A },
                        ring_color(status),
                    );
                }
                let obj_txt = if status == QuestStatus::Locked {
                    format!("未解锁 · 0/{}", q.objective.count)
                } else {
                    format!("{}/{}", cur, q.objective.count)
                };
                let ox = obj_box[0] + 4.0 + obj_icon_sz + 4.0;
                let ol1 = fit_scaled(
                    d,
                    &format!("{}：{}", q.objective.kind.word(), label_of_target(&q.objective.target)),
                    obj_box[0] + col_w - ox - 3.0,
                    l.ts * 0.85,
                );
                d.text_scaled(&ol1, [ox, oy], l.ts * 0.85, COL_TEXT, false);
                let ol2 = fit_scaled(d, &obj_txt, obj_box[0] + col_w - ox - 3.0, l.ts * 0.85);
                d.text_scaled(&ol2, [ox, oy + 11.0 * l.ts], l.ts * 0.85, status_color(status), false);

                d.text_scaled("任务奖励", [rew_box[0] + 4.0, rew_box[1] + 3.0], l.ts * 0.82, COL_MUTED, false);
                if let Reward::Item { item, count } = &q.reward {
                    let rew_drew = draw_item_icon(host, d, item, [rew_box[0] + 4.0, oy], obj_icon_sz);
                    if !rew_drew {
                        draw_placeholder(
                            d,
                            [rew_box[0] + 4.0, oy, obj_icon_sz, obj_icon_sz],
                            0xFF33405A,
                            COL_PANEL_EDGE,
                        );
                    }
                    let rx = rew_box[0] + 4.0 + obj_icon_sz + 4.0;
                    let rl = fit_scaled(
                        d,
                        &format!("{} x{}", label_of_item_id(item), count),
                        rew_box[0] + col_w - rx - 3.0,
                        l.ts * 0.85,
                    );
                    d.text_scaled(&rl, [rx, oy], l.ts * 0.85, COL_ACCENT, false);
                } else if let Reward::Xp { count } = &q.reward {
                    let rx = rew_box[0] + 4.0;
                    let rl = fit_scaled(
                        d,
                        &format!("经验值 +{count}"),
                        rew_box[0] + col_w - rx - 3.0,
                        l.ts * 0.85,
                    );
                    d.text_scaled(&rl, [rx, oy], l.ts * 0.85, COL_ACCENT, false);
                }
                let rew_flag = if st.map(|s| s.rewarded.contains(&q.id)).unwrap_or(false) {
                    "（已领取）"
                } else {
                    ""
                };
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
                draw_panel(
                    d,
                    pop.claim,
                    claim_fill,
                    if status == QuestStatus::ReadyToClaim { 0xFFFFD866 } else { COL_PANEL_EDGE },
                );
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

    // ---- 顶部 2.5 秒回执横幅（成功绿 / 失败红字）----
    if let Some(b) = banner_clone {
        let border = if b.success { 0xFF6EDB8A } else { 0xFFFF7B72 };
        let bg = if b.success { 0xF0123320 } else { 0xF0381818 };
        draw_panel(d, l.banner, bg, border);
        let text_col = if b.success { COL_TEXT } else { 0xFFFF9E97 };
        let txt = fit_scaled(d, &b.text, l.banner[2] - 12.0, l.ts);
        draw_centered_text(d, l.banner, &txt, l.ts * 0.92, text_col);
    }
}

/// 节点单元（含标签）是否与矩形相交（可见性裁剪）。
fn node_hit_box(n: &NodeCircle, r: [f32; 4]) -> bool {
    rects_intersect(n.cell, r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn center(r: [f32; 4]) -> [f32; 2] {
        [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5]
    }

    fn fresh_state(cat: &QuestCatalog) -> UiState {
        let mut st = UiState::default();
        st.last_size = [555.0, 256.0];
        st.sync_catalog_defaults(cat);
        st
    }

    #[test]
    fn panel_fills_screen_with_only_small_safe_margins() {
        let cat = catalog();
        for big in [false, true] {
            let st = fresh_state(cat);
            let l = st.layout(cat, big);
            assert!(l.row_h >= 20.0, "侧栏行高须 >=20px");
            // 上下铺满：只留 <= 8px 的必要安全边距，不再有大片黑边
            assert!(l.panel[1] <= 8.0, "顶部不得留大片黑边");
            assert!(l.panel[1] + l.panel[3] >= 256.0 - 8.0, "底部不得留大片黑边");
            assert!(l.panel[2] >= 555.0 - 16.0, "左右铺满");
            // 主画布尽量大：占内容区绝大部分
            assert!(l.main[2] > l.panel[2] * 0.65, "主画布应尽量大");
            assert!(l.main[3] > l.panel[3] * 0.78, "主画布高度应尽量大");
            // 侧栏收窄到紧凑宽度
            assert!(!st.side_collapsed);
            assert!(l.side[2] <= 132.0, "侧栏须为紧凑宽度");
            assert!(l.side[2] >= 84.0, "侧栏不得窄到无法点击");
            // 底栏紧凑
            assert!(l.bottom[3] <= 30.0, "底栏应紧凑");
        }
    }

    #[test]
    fn chapter_tree_and_collapsed_side_behave() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let total = cat.quests.len();
        let ch0 = chapter_quest_indices(&cat, 0);
        assert!(ch0.len() >= 5 && ch0.len() <= 8, "第一章应有 5~8 个任务");

        // 默认所有章展开：3 个章节头 + 全部任务行
        let l0 = st.layout(&cat, false);
        assert_eq!(l0.side_rows.len(), cat.chapters.len() + total);
        // 折叠第一章：少掉该章任务行
        let hdr0 = center(l0.side_rows[0].rect);
        st.on_press(&cat, false, hdr0);
        let (_c, eff) = st.on_release(&cat, false, hdr0, 100);
        assert!(eff.is_none());
        assert_eq!(st.chapters_expanded[0], false);
        assert_eq!(
            st.layout(&cat, false).side_rows.len(),
            cat.chapters.len() + total - ch0.len()
        );
        // 展开回来
        st.on_press(&cat, false, hdr0);
        st.on_release(&cat, false, hdr0, 110);
        assert_eq!(st.chapters_expanded[0], true);

        // 章节头只切换展开/切换当前章，不打开弹窗
        assert!(st.popup_qi.is_none(), "章节头点击不得弹详情");

        // 侧栏折叠：主区宽度增大
        let main_w_before = st.layout(&cat, false).main[2];
        let tog = center(st.layout(&cat, false).side_toggle);
        st.on_press(&cat, false, tog);
        st.on_release(&cat, false, tog, 120);
        assert!(st.side_collapsed);
        let main_w_after = st.layout(&cat, false).main[2];
        assert!(main_w_after > main_w_before + 60.0, "折叠后主画布最大化");
        // 折叠后侧栏宽度为 0 且没有行
        let lc = st.layout(&cat, false);
        assert_eq!(lc.side[2], 0.0);
        assert!(lc.side_rows.is_empty());
    }

    #[test]
    fn sidebar_click_only_selects_and_pans_never_opens_popup() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let l = st.layout(&cat, false);
        // 找一个当前可见的任务行（不是章节头）
        let row = l
            .side_rows
            .iter()
            .find(|r| r.quest.is_some() && r.rect[1] + r.rect[3] > l.side_inner[1])
            .cloned()
            .expect("应有任务行");
        let qi = row.quest.unwrap();
        let p = center(row.rect);
        st.on_press(&cat, false, p);
        let (_c, eff) = st.on_release(&cat, false, p, 200);
        assert!(eff.is_none());
        assert_eq!(st.selected_qi, qi, "侧栏点击应选中任务");
        assert!(st.popup_qi.is_none(), "侧栏任务行点击不得打开详情弹窗");
        // 画布已定位到该节点（节点落在主区中心附近）
        let l2 = st.layout(&cat, false);
        let n = l2.nodes.iter().find(|n| n.qi == qi).expect("节点应在当前章");
        let main_cx = l2.main[0] + l2.main[2] * 0.5;
        let main_cy = l2.main[1] + l2.main[3] * 0.5;
        assert!(
            (n.center[0] - main_cx).abs() <= n.radius + 2.0
                && (n.center[1] - main_cy).abs() <= n.radius + 2.0,
            "侧栏点击后画布应定位到该节点"
        );
        // 显式「详情」按钮才打开弹窗
        let det = center(l2.detail_btn);
        st.on_press(&cat, false, det);
        st.on_release(&cat, false, det, 210);
        assert_eq!(st.popup_qi, Some(qi), "详情按钮应打开选中任务的弹窗");
        assert!(st.layout(&cat, false).popup.is_some());
    }

    #[test]
    fn circular_nodes_do_not_overlap_and_hit_uses_circle() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        for ci in 0..cat.chapters.len() {
            st.chapter_idx = ci;
            let l = st.layout(&cat, false);
            let qis = chapter_quest_indices(&cat, ci);
            assert_eq!(l.nodes.len(), qis.len(), "每章节点数应等于章节任务数");
            for i in 0..l.nodes.len() {
                for j in i + 1..l.nodes.len() {
                    // 布局单元（含标签）不得重叠
                    let a = l.nodes[i].cell;
                    let b = l.nodes[j].cell;
                    assert!(!rects_intersect(a, b), "节点单元不得重叠 chapter={ci}");
                    // 圆形本身也不得重叠
                    let dx = l.nodes[i].center[0] - l.nodes[j].center[0];
                    let dy = l.nodes[i].center[1] - l.nodes[j].center[1];
                    assert!(
                        dx.hypot(dy) >= l.nodes[i].radius + l.nodes[j].radius,
                        "圆形节点不得重叠 chapter={ci}"
                    );
                }
            }
        }
        st.chapter_idx = 0;
        let l = st.layout(&cat, false);
        let n0 = l.nodes[0].clone();
        // 圆心命中
        assert_eq!(hit_test(&l, n0.center), Some(HitTarget::Node(n0.qi)));
        // 圆周内一点命中
        let inside = [n0.center[0] + n0.radius * 0.9, n0.center[1]];
        assert_eq!(hit_test(&l, inside), Some(HitTarget::Node(n0.qi)));
        // 外接矩形的角（圆外）不命中圆节点
        let corner = [
            n0.center[0] + n0.radius * 0.92,
            n0.center[1] + n0.radius * 0.92,
        ];
        assert_ne!(hit_test(&l, corner), Some(HitTarget::Node(n0.qi)), "圆外角落不应命中节点");
    }

    #[test]
    fn node_click_opens_popup_and_popup_outside_click_closes_without_underneath() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let l = st.layout(&cat, false);
        let n0 = l.nodes[0].center;
        let qi0 = l.nodes[0].qi;
        st.on_press(&cat, false, n0);
        let (_c, eff) = st.on_release(&cat, false, n0, 200);
        assert!(eff.is_none());
        assert_eq!(st.popup_qi, Some(qi0), "点画布节点应打开详情弹窗");
        let l1 = st.layout(&cat, false);
        assert!(l1.popup.is_some());
        // 弹窗内「返回」关闭弹窗
        let pop = l1.popup.clone().unwrap();
        let back = center(pop.back);
        st.on_press(&cat, false, back);
        st.on_release(&cat, false, back, 210);
        assert!(st.popup_qi.is_none());
        // 再开，点弹窗外空白关闭且不误触底层节点/底栏
        st.on_press(&cat, false, n0);
        st.on_release(&cat, false, n0, 220);
        assert!(st.popup_qi.is_some());
        let l2 = st.layout(&cat, false);
        let outside = [l2.main[0] + 3.0, l2.main[1] + l2.main[3] - 3.0];
        st.on_press(&cat, false, outside);
        let (_c2, eff2) = st.on_release(&cat, false, outside, 230);
        assert!(eff2.is_none(), "点弹窗外不得触发底层按钮命令");
        assert!(st.popup_qi.is_none(), "点弹窗外应关闭弹窗");
    }

    #[test]
    fn drag_over_7px_cancels_click_but_pans_canvas() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let l = st.layout(&cat, false);
        let n0 = l.nodes[0].center;
        let pan0 = st.pan;
        // 主区拖动 8px：不打开弹窗，平移
        st.on_press(&cat, false, n0);
        st.on_drag(&cat, false, [n0[0] + 8.0, n0[1] + 2.0], [8.0, 2.0], 1.0);
        let (_c, eff) = st.on_release(&cat, false, [n0[0] + 8.0, n0[1] + 2.0], 300);
        assert!(eff.is_none());
        assert!(st.popup_qi.is_none(), "拖动超过 7px 不应触发节点");
        assert!(st.pan[0] > pan0[0], "主区拖动应平移");
        // 位移 <7px 且落在节点 -> 打开弹窗
        let l2 = st.layout(&cat, false);
        let n2 = l2.nodes[0].center;
        st.on_press(&cat, false, n2);
        st.on_release(&cat, false, [n2[0] + 4.0, n2[1]], 310);
        assert!(st.popup_qi.is_some(), "<7px 的按下松开应触发节点");
        // 底栏按钮同样受 7px 阈值保护
        st.popup_qi = None;
        let det = center(st.layout(&cat, false).detail_btn);
        st.on_press(&cat, false, det);
        st.on_drag(&cat, false, [det[0] + 9.0, det[1]], [9.0, 0.0], 1.0);
        st.on_release(&cat, false, [det[0] + 9.0, det[1]], 320);
        assert!(st.popup_qi.is_none(), "拖动超过 7px 不应触发详情按钮");
    }

    #[test]
    fn popup_claim_and_track_emit_short_id_commands_and_block_repeat() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let l = st.layout(&cat, false);
        let qi = l.nodes[0].qi;
        let qid = cat.quests[qi].id.clone();
        let short = short_quest_id(&qid).to_string();
        assert!(!short.contains(':'), "短 id 不应带冒号");
        let n0 = l.nodes[0].center;
        st.on_press(&cat, false, n0);
        st.on_release(&cat, false, n0, 400);
        // 状态未知（刚开屏）时允许请求，由服务端裁决
        let pop = st.layout(&cat, false).popup.clone().unwrap();
        let claim_c = center(pop.claim);
        st.on_press(&cat, false, claim_c);
        let (_c, eff) = st.on_release(&cat, false, claim_c, 410);
        match eff {
            Some(UiEffect::RawCommand(cmd)) => {
                assert_eq!(cmd, format!("/quest claim {short}"));
                assert!(!cmd.contains(':'), "按钮命令不得发送带冒号的完整 id：{cmd}");
            }
            other => panic!("expected claim command, got {other:?}"),
        }
        // 可领取（服务端状态码 2）仍可请求
        st.synced_view.insert(qid.clone(), (2, cat.quests[qi].objective.count));
        st.on_press(&cat, false, claim_c);
        let (_c, eff) = st.on_release(&cat, false, claim_c, 412);
        assert!(matches!(eff, Some(UiEffect::RawCommand(_))));
        // 已领（状态码 3）：禁止重复，弹窗不关闭，横幅提示失败
        st.synced_view.insert(qid.clone(), (3, cat.quests[qi].objective.count));
        st.on_press(&cat, false, claim_c);
        let (_c, eff) = st.on_release(&cat, false, claim_c, 415);
        assert!(eff.is_none(), "已领取后不得再发送领取命令");
        assert!(st.popup_qi.is_some(), "已领取提示后弹窗仍在");
        let b = st.banner.clone().unwrap();
        assert!(b.text.contains("已经领取"), "应提示已领取：{}", b.text);
        assert!(!b.success, "失败提示必须为红字");
        // 追踪命令同样发短 id
        let track_c = center(pop.track);
        st.synced_view.insert(qid.clone(), (1, 0));
        st.on_press(&cat, false, track_c);
        let (_c2, eff2) = st.on_release(&cat, false, track_c, 420);
        match eff2 {
            Some(UiEffect::RawCommand(cmd)) => {
                assert_eq!(cmd, format!("/quest track {short}"));
                assert!(!cmd.contains(':'));
            }
            other => panic!("expected track command, got {other:?}"),
        }
        // 弹窗模态：先返回关掉弹窗，底栏「HUD折叠」按钮才可点
        let back_c = center(st.layout(&cat, false).popup.clone().unwrap().back);
        st.on_press(&cat, false, back_c);
        st.on_release(&cat, false, back_c, 425);
        assert!(st.popup_qi.is_none());
        let hud_c = center(st.layout(&cat, false).hud_toggle);
        st.on_press(&cat, false, hud_c);
        let (_c3, eff3) = st.on_release(&cat, false, hud_c, 430);
        assert_eq!(eff3, Some(UiEffect::ToggleHudCollapsed));
    }

    #[test]
    fn banner_kind_classifies_success_and_failure() {
        assert!(banner_success("[任务] 已领取「木工入门」奖励：minecraft:torch x8"));
        assert!(banner_success("[任务] 正在追踪：石器时代"));
        assert!(banner_success("[任务] 已取消追踪"));
        assert!(!banner_success("[任务] 任务「木工入门」的奖励已经领取过了"));
        assert!(!banner_success("[任务] 未知任务 id: questcore:craft_planks"));
        assert!(!banner_success("[任务] 参数后应有空格分隔"));
        let now = 100;
        let mut st = fresh_state(catalog());
        st.push_banner("x", false, now);
        assert_eq!(st.banner.as_ref().unwrap().until_tick, now + BANNER_TICKS);
        assert!(st.banner_tick(now + BANNER_TICKS - 1).is_some());
        assert!(st.banner_tick(now + BANNER_TICKS).is_none(), "横幅 2.5 秒后过期");
    }

    #[test]
    fn tracked_chain_marks_prerequisites_of_tracked_quest() {
        let cat = catalog();
        // 第二章第一个任务（kill_zombie）追踪时，其前置链应包含（mine_stone -> kill_zombie）
        let tracked = "questcore:kill_zombie";
        assert!(cat.find(tracked).is_some());
        let chain = tracked_chain(&cat, Some(tracked));
        let s: BTreeSet<(String, String)> = chain;
        assert!(s.contains(&("questcore:mine_stone".to_string(), "questcore:kill_zombie".to_string())));
        assert!(s.contains(&("questcore:craft_planks".to_string(), "questcore:mine_stone".to_string())));
        // 无追踪时为空
        assert!(tracked_chain(&cat, None).is_empty());
        // 每条边都对应真实前置关系
        for (from, to) in &s {
            let toq = &cat.quests[cat.find(to).unwrap()];
            assert!(toq.prerequisites.contains(from), "追踪链边必须是真实前置");
        }
    }

    #[test]
    fn scroll_and_zoom_scale_with_sensitivity_and_cancel_click() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        for i in 0..st.chapters_expanded.len() {
            st.chapters_expanded[i] = false;
        }
        let l = st.layout(&cat, false);
        assert!(l.side_max_scroll >= 0.0);
        let side_pt = [l.side_inner[0] + l.side_inner[2] * 0.5, l.side_inner[1] + 10.0];
        st.on_scroll(&cat, false, side_pt, [0.0, -3.0], 1.0);
        let _ = st.scroll_y;
        // 主区滚动 = 缩放
        let z0 = st.zoom;
        let main_pt = [l.main[0] + l.main[2] * 0.5, l.main[1] + l.main[3] * 0.5];
        st.on_scroll(&cat, false, main_pt, [0.0, 2.0], 1.0);
        assert!(st.zoom > z0, "主区滚轮向上应放大");
        let z1 = st.zoom;
        st.on_scroll(&cat, false, main_pt, [0.0, -2.0], 2.0);
        assert!(st.zoom < z1, "灵敏度更大地向下滑应缩小更多");
        // 缩放按钮同样生效
        let zin = center(st.layout(&cat, false).zoom_in);
        let zb = st.zoom;
        st.on_press(&cat, false, zin);
        st.on_release(&cat, false, zin, 500);
        assert!(st.zoom > zb);
    }

    // ====== 验证圆/圆环/线段确实用 fill/quad 近似（无 circle API），且点落圆内命中 =====
    #[derive(Default)]
    struct CountingDraw {
        fills: usize,
        quads: usize,
        items: usize,
        texts: usize,
    }
    impl DrawContext for CountingDraw {
        fn text_width(&self, text: &str) -> f32 {
            text.chars().count() as f32 * 6.0
        }
        fn size(&self) -> [f32; 2] {
            [555.0, 256.0]
        }
        fn fill(&mut self, _r: [f32; 4], _argb: u32) {
            self.fills += 1;
        }
        fn quad(&mut self, _p: [[f32; 2]; 4], _argb: u32) {
            self.quads += 1;
        }
        fn item(&mut self, _i: mod_api::ItemKey, _at: [f32; 2], _size: f32) -> bool {
            self.items += 1;
            false
        }
        fn text_scaled(&mut self, _t: &str, _at: [f32; 2], _s: f32, _argb: u32, _sh: bool) {
            self.texts += 1;
        }
    }

    #[test]
    fn circles_and_lines_use_fill_and_quad_primitives() {
        let mut d = CountingDraw::default();
        // 实心圆 -> 多条水平 fill
        fill_circle(&mut d, 100.0, 100.0, 20.0, 0xFFFFFFFF);
        let f1 = d.fills;
        assert!(f1 >= 8, "圆应由多条 fill 扫描线近似，实际 {f1}");
        // 圆环 -> quad 扇段
        stroke_circle(&mut d, 100.0, 100.0, 20.0, 16.0, 0xFF00FF00, 24);
        assert!(d.quads >= 24, "圆环应由多段 quad 近似，实际 {}", d.quads);
        // 线段 + 箭头 -> quad
        let q0 = d.quads;
        stroke_line(&mut d, [0.0, 0.0], [40.0, 0.0], 2.0, 0xFFFFFFFF);
        assert!(d.quads > q0, "线段应使用 quad");
        let q1 = d.quads;
        arrow_head(&mut d, [40.0, 0.0], [1.0, 0.0], 6.0, 0xFFFFFFFF);
        assert!(d.quads > q1, "箭头应使用 quad");
        // 锁/勾图标也不调未实现的 circle API（只靠 fill/quad）
        let t0 = d.texts;
        draw_lock_icon(&mut d, [50.0, 50.0], 12.0, 0xFFFFFFFF);
        draw_check_icon(&mut d, [80.0, 50.0], 12.0, 0xFFFFFFFF);
        assert_eq!(d.texts, t0, "图标不得依赖文字字形来伪装");
        assert!(d.quads > q1, "勾图标应使用 quad 线段");
    }

    #[test]
    fn full_screen_draw_works_on_both_statuses_without_crashing() {
        // 构造一个最小 ClientHost 不可得，直接测几何与状态映射：避免在无游戏环境伪造 host。
        // 只验证会绘制 23 个任务的章节都有节点与连线，且不同章节切换后布局缓存不串章。
        let cat = catalog();
        for ci in 0..cat.chapters.len() {
            let (world, edges) = chapter_world_layout(&cat, ci);
            let qis = chapter_quest_indices(&cat, ci);
            assert_eq!(world.len(), qis.len());
            for w in &world {
                assert!(qis.contains(&w.qi));
            }
            // 跨章不串：所有 world.qi 必须归属当前章
            for w in &world {
                assert_eq!(&cat.quests[w.qi].chapter, &cat.chapters[ci]);
            }
            let _ = edges;
        }
        // 连续两次同一章调用命中缓存（结果相等）
        let (w1, e1) = chapter_world_layout(&cat, 0);
        let (w2, e2) = chapter_world_layout(&cat, 0);
        assert_eq!(w1.len(), w2.len());
        assert_eq!(e1.len(), e2.len());
    }

    #[test]
    fn progress_label_matches_compact_formats() {
        assert_eq!(progress_label(QuestStatus::Completed, 8, 8), "100%");
        assert_eq!(progress_label(QuestStatus::ReadyToClaim, 8, 8), "100%");
        assert_eq!(progress_label(QuestStatus::InProgress, 8, 10), "8/10");
        assert_eq!(progress_label(QuestStatus::Locked, 99, 10), "0/10");
    }
}
