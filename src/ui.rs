//! 任务书全屏界面（FTB 式）：左侧章节组/章节树 + 主区圆形任务节点图 + 详情弹窗。
//!
//! 铁律：
//! - 客户端只读服务端同步的 `QuestProgress`（含服务端下发的 `synced_view` 状态/进度），
//!   绝不本地推导解锁/完成/可领取状态，绝不修改进度附件。
//! - 追踪 / 取消追踪 / 领奖动作只生成命令字符串进入 `lib.rs` 的命令队列，由 `client_tick_pre` 统一发送。
//! - 绘制几何与命中测试共用同一套 `Layout` 纯函数几何，保证大字模式 / 任意窗口尺寸下点击位置精确。
//! - 数据层级：章节组 Group -> 章节 Chapter -> 任务 Quest。侧栏只列组和章节，绝不列单个任务；
//!   点击章节行 = 切换右侧画布到该章节的任务节点图（唯一入口），绝不弹详情弹窗；
//!   只有点击画布上的圆形节点或底栏「详情」按钮才打开详情弹窗。
//! - 顶部安全区：避开启动器左上 H/... 与右上 Back 按钮；当前「组 · 章节」标题居中显示在安全区里。
//! - 触摸手势：按下只记录候选；拖动累计位移 ≥7px 取消本次点按；松开时位移 <7px 且仍落在原目标才触发。
//! - 手机纵向滑动会被 Sunrise 的 TouchPointer 判成 Scroll（只发滚轮），`screen_mouse_dragged_pre`
//!   拖动不可靠，因此主画布把 scroll / 触摸滑动直接当作**平移**（不再缩放），方向跟随手指；
//!   缩放只由右下角 − / 1:1 / + 按钮负责，平移复位只由左下角 ◎ 回中按钮负责。
//! - 未解锁节点保留物品图标，只在右下角叠小锁徽章（不替换成大锁头）。
//! - 依赖连线是「运输带/传送带」风格：细底带 + 两侧弱挡边 + 沿通路方向连续的人字形箭头 + 末端箭头；
//!   **两点直连**（源节点圆周到目标节点圆周，一条直线/斜线，不拐直角、无圆形接头块）；
//!   完成绿、追踪金、未完成灰。布局间距（24/16）+ 每层按父节点重心排序，保证直连不压节点/文字。
//! - 领取/追踪命令一律发送**短任务 id**（`craft_planks`），服务端 `canon_id` 自动补 `questcore:`。
//! - 关闭界面不再放屏幕内按钮：使用启动器原生 Back / Esc（`screen_key_pressed_pre`）。
//! - DrawContext 没有 circle/line API：圆与圆环用 `fill` 扫描线 + `quad` 扇形近似，线段用 `quad`。

use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::TAU;
use std::sync::{Mutex, OnceLock};

use mod_api::{ClientHost, DrawContext, Identifier};

use crate::progress::{QuestProgress, QuestStatus, status_from_code};
use crate::quest_def::{
    ObjType, Quest, QuestCatalog, Reward, catalog, headline, label_of_item_id, objective_label,
    quest_icon_id,
};

pub const DRAG_THRESHOLD: f32 = 7.0;
pub const BANNER_TICKS: u32 = 50; // 20 tick/s -> 50 tick = 2.5 秒
/// 滚轮 / 触摸滑动每 1.0 单位 scroll 的平移像素（再乘 `scroll_sensitivity`）。
pub const PAN_SCROLL_STEP: f32 = 34.0;
/// 四向平移按钮每次点击的平移像素（再乘 `scroll_sensitivity`）。
pub const PAN_BTN_STEP: f32 = 32.0;
/// 顶部安全区基础高度（ts=1）：实机测得上排原生按钮（左上 H/... 与右上 Back）下沿约在 40px，
/// 取 42px 让任务书面板/侧栏/画布整体从按钮下方开始，标题居中放在这段安全区里。
/// 注意：HUD 仍在右上 y=6（`hud::HUD_TOP_Y`），与这里的安全区是两套东西，互不影响。
pub const TOP_SAFE: f32 = 42.0;

const COL_BACKDROP: u32 = 0xE60A0D14;
const COL_PANEL: u32 = 0xF0161B26;
const COL_PANEL_EDGE: u32 = 0xFF3A4358;
const COL_ACCENT: u32 = 0xFFE0B84C;
const COL_TEXT: u32 = 0xFFF2F4F8;
const COL_MUTED: u32 = 0xFFAAB2C0;
const COL_DIM: u32 = 0xFF727C8C;
const COL_ROW_SEL: u32 = 0xFF2C3A54;
const COL_CHAPTER: u32 = 0xFF263247;
const COL_GROUP: u32 = 0xFF2F3B52;
const COL_BTN: u32 = 0xFF2C3750;
const COL_BTN_GOLD: u32 = 0xFF6E5622;
const COL_BTN_GREEN: u32 = 0xFF2B5A38;
const COL_BTN_DISABLED: u32 = 0xFF2A2F3A;
const COL_TRACK: u32 = 0xFF12161E;
const COL_THUMB: u32 = 0xFF8894AA;
const COL_RING_LOCKED: u32 = 0xFF5B6578;
const COL_RING_INPROG: u32 = 0xFF4A90E2;
const COL_RING_READY: u32 = 0xFFFFD866;
const COL_RING_DONE: u32 = 0xFF6EDB8A;

/// 运输带（传送带）连线配色：`(带体, 连续人字箭头, 末端箭头)`。
pub const BELT_TRACKED: (u32, u32, u32) = (0xFF6E5622, 0xFFE0B84C, 0xFFFFE9A3);
pub const BELT_DONE: (u32, u32, u32) = (0xFF2B5A38, 0xFF7CE38B, 0xFFB7F5C2);
pub const BELT_PENDING: (u32, u32, u32) = (0xFF2A3242, 0xFF5A6880, 0xFF8894AA);

/// 世界坐标（zoom=1、ts=1）下的节点单元：圆形节点 + 下方两行文字。
/// 间距取 24/16（层间/行间）：直连（斜向）传送带需要走廊，旧 16/8 时「夜之试炼」「深岩宝藏」
/// 两章的斜线会压住同层中间节点的标题/进度文字。24/16 在重心行序下四章全部无冲突。
const CELL_W: f32 = 64.0;
const CELL_H: f32 = 72.0;
const NODE_R: f32 = 23.0;
const GAP_X: f32 = 24.0;
const GAP_Y: f32 = 16.0;
/// 节点下方标签的最大宽度（世界 px）：保证直连斜线不压到别节点的文字。
pub const NODE_LABEL_W: f32 = 44.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitTarget {
    SideToggle,
    HudToggle,
    Details,
    ZoomIn,
    ZoomOut,
    ZoomRes,
    PanCenter,
    PanUp,
    PanDown,
    PanLeft,
    PanRight,
    GroupHdr(usize),
    ChapterRow(usize),
    Node(usize),
    PopupClaim(usize),
    PopupTrack(usize),
    PopupBack,
}

/// 侧栏行：只有章节组头与章节行，绝不含单个任务。
#[derive(Clone, Debug)]
pub struct SideRow {
    pub group: Option<usize>,
    pub chapter: Option<usize>,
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
    /// 顶部安全区下沿（内容从它下面开始）。
    pub top_safe: f32,
    /// 顶部居中的「组 · 章节」标题栏。
    pub title_bar: [f32; 4],
    pub panel: [f32; 4],
    pub side: [f32; 4],
    pub side_inner: [f32; 4],
    pub side_rows: Vec<SideRow>,
    pub side_max_scroll: f32,
    pub main: [f32; 4],
    /// 画布自动居中基准偏移（`st.pan` 是在它之上的用户偏移）。
    pub base_pan: [f32; 2],
    pub nodes: Vec<NodeCircle>,
    pub edges: Vec<(usize, usize)>,
    pub zoom_in: [f32; 4],
    pub zoom_out: [f32; 4],
    pub zoom_res: [f32; 4],
    /// 画布左下角十字平移按钮：↑ ↓ ← → 与中心「回中」◎。
    pub pan_center: [f32; 4],
    pub pan_up: [f32; 4],
    pub pan_down: [f32; 4],
    pub pan_left: [f32; 4],
    pub pan_right: [f32; 4],
    pub side_toggle: [f32; 4],
    pub hud_toggle: [f32; 4],
    pub detail_btn: [f32; 4],
    pub bottom: [f32; 4],
    pub banner: [f32; 4],
    pub popup: Option<PopupRect>,
}

/// 某章节下的任务索引：同时匹配章节名与所属组名（防止不同组出现同名章节串台）。
pub fn chapter_quest_indices(cat: &QuestCatalog, chapter_idx: usize) -> Vec<usize> {
    let (Some(ch), Some(grp)) = (
        cat.chapters.get(chapter_idx),
        cat.chapter_group.get(chapter_idx),
    ) else {
        return Vec::new();
    };
    cat.quests
        .iter()
        .enumerate()
        .filter(|(_, q)| &q.chapter == ch && &q.group == grp)
        .map(|(i, _)| i)
        .collect()
}

/// 章节组下的全部任务索引。
pub fn group_quest_indices(cat: &QuestCatalog, group_idx: usize) -> Vec<usize> {
    let Some(g) = cat.groups.get(group_idx) else {
        return Vec::new();
    };
    cat.quests
        .iter()
        .enumerate()
        .filter(|(_, q)| &q.group == g)
        .map(|(i, _)| i)
        .collect()
}

/// 顶部标题文案：`组 · 章节`（无组名时只显示章节）。
pub fn chapter_title(cat: &QuestCatalog, chapter_idx: usize) -> String {
    let ch = cat.chapters.get(chapter_idx).cloned().unwrap_or_default();
    let grp = cat
        .group_index_of_chapter(chapter_idx)
        .and_then(|gi| cat.groups.get(gi).cloned())
        .unwrap_or_default();
    if grp.is_empty() {
        ch
    } else {
        format!("{grp} · {ch}")
    }
}

fn intersects_vert(inner_y: f32, inner_h: f32, y: f32, h: f32) -> bool {
    y + h > inner_y && y < inner_y + inner_h
}

fn rects_intersect(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

/// 主区内章节任务的层级（同一章内限制于 `prerequisites` 在同章的深度；跨章前置视为第 0 层）。
fn chapter_layers(cat: &QuestCatalog, chapter_idx: usize, qis: &[usize]) -> Vec<usize> {
    let (Some(ch), Some(grp)) = (
        cat.chapters.get(chapter_idx),
        cat.chapter_group.get(chapter_idx),
    ) else {
        return Vec::new();
    };
    let mut layers: Vec<usize> = Vec::new();
    for i in 0..qis.len() {
        let qi = qis[i];
        let q = &cat.quests[qi];
        let mut layer = 0usize;
        for p in &q.prerequisites {
            if let Some(pi) = cat.find(p) {
                if &cat.quests[pi].chapter == ch && &cat.quests[pi].group == grp {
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
    // 每层先按「父节点所在行的重心」排序：让同层的兄弟节点按上游位置排开，
    // 直连（斜向）传送带就不会横跨同层中间节点而压住它的标题/进度文字。
    let mut by_layer: Vec<Vec<usize>> = vec![Vec::new(); max_layer + 1];
    for (i, qi) in qis.iter().enumerate() {
        let l = layers.get(i).copied().unwrap_or(0).min(max_layer);
        by_layer[l].push(*qi);
    }
    for l in 0..=max_layer {
        if l == 0 {
            continue;
        }
        let mut keyed: Vec<(f32, usize)> = Vec::with_capacity(by_layer[l].len());
        for (pos, qi) in by_layer[l].iter().enumerate() {
            let mut sum = 0.0_f32;
            let mut cnt = 0.0_f32;
            for p in &cat.quests[*qi].prerequisites {
                if let Some(pi) = cat.find(p) {
                    for pl in 0..l {
                        if let Some(idx) = by_layer[pl].iter().position(|x| *x == pi) {
                            sum += idx as f32;
                            cnt += 1.0;
                        }
                    }
                }
            }
            let bary = if cnt > 0.0 { sum / cnt } else { pos as f32 };
            keyed.push((bary, *qi));
        }
        keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        by_layer[l] = keyed.into_iter().map(|(_, qi)| qi).collect();
    }
    let mut nodes: Vec<WorldNode> = Vec::with_capacity(qis.len());
    for (l, items) in by_layer.iter().enumerate() {
        for (row, qi) in items.iter().enumerate() {
            let wx = l as f32 * (CELL_W + GAP_X);
            let wy = row as f32 * (CELL_H + GAP_Y);
            nodes.push(WorldNode {
                qi: *qi,
                wx,
                wy,
            });
        }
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

/// 让某章节的节点图在主区自动居中的 pan 基准（`st.pan` 默认 `[0,0]` 即居中）。
pub fn centered_pan(cat: &QuestCatalog, chapter_idx: usize, main: [f32; 4], scale: f32) -> [f32; 2] {
    let (world, _) = chapter_world_layout(cat, chapter_idx);
    if world.is_empty() {
        return [12.0, 12.0];
    }
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    for w in &world {
        min_x = min_x.min(w.wx);
        min_y = min_y.min(w.wy);
        max_x = max_x.max(w.wx + CELL_W);
        max_y = max_y.max(w.wy + CELL_H);
    }
    let bw = (max_x - min_x) * scale;
    let bh = (max_y - min_y) * scale;
    let pan_x = (main[2] - bw) * 0.5 - min_x * scale;
    let pan_y = (main[3] - bh) * 0.5 - min_y * scale;
    [pan_x, pan_y]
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

/// 连线种类：追踪链（金）> 前置已完成（绿）> 未完成（灰）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeKind {
    Tracked,
    Done,
    Pending,
}

pub fn edge_kind(done: bool, on_track: bool) -> EdgeKind {
    if on_track {
        EdgeKind::Tracked
    } else if done {
        EdgeKind::Done
    } else {
        EdgeKind::Pending
    }
}

/// 运输带配色 `(带体, 连续人字箭头, 末端箭头)`。
pub fn edge_colors(kind: EdgeKind) -> (u32, u32, u32) {
    match kind {
        EdgeKind::Tracked => BELT_TRACKED,
        EdgeKind::Done => BELT_DONE,
        EdgeKind::Pending => BELT_PENDING,
    }
}

pub fn compute_layout(sw: f32, sh: f32, big: bool, cat: &QuestCatalog, st: &UiState) -> Layout {
    let ts = if big { 1.22 } else { 1.0 };
    let row_h = if big { 28.0 } else { 22.0 };

    // 顶部安全区：避开左上 H/... 与右上 Back；标题居中放在安全区里。
    let top_safe = (TOP_SAFE * ts).max(28.0);
    let edge = 4.0;
    let side_safe = (70.0 * ts).min(sw * 0.24).max(8.0);
    let title_bar = [
        side_safe,
        2.0,
        (sw - side_safe * 2.0).max(80.0),
        (top_safe - 4.0).max(14.0),
    ];
    let panel = [
        edge,
        top_safe,
        (sw - edge * 2.0).max(120.0),
        (sh - top_safe - edge).max(80.0),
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
    let side_w = (content[2] * 0.26).clamp(88.0, 132.0).min(content[2] * 0.42);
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

    // 侧边栏行：章节组头（展开/折叠） + 已展开组下的章节行；绝不含单个任务。
    let mut side_rows: Vec<SideRow> = Vec::new();
    if !st.side_collapsed {
        let mut ry = side_inner[1] - st.scroll_y;
        for gi in 0..cat.groups.len() {
            let expanded = st.groups_expanded.get(gi).copied().unwrap_or(true);
            let r = [side_inner[0], ry, side_inner[2], row_h - 1.0];
            side_rows.push(SideRow {
                group: Some(gi),
                chapter: None,
                expanded,
                rect: r,
            });
            ry += row_h;
            if expanded {
                let chapters: Vec<usize> = cat
                    .group_chapters
                    .get(gi)
                    .cloned()
                    .unwrap_or_default();
                for ci in chapters {
                    let r2 = [
                        side_inner[0] + 3.0,
                        ry,
                        (side_inner[2] - 3.0).max(20.0),
                        row_h - 1.0,
                    ];
                    side_rows.push(SideRow {
                        group: None,
                        chapter: Some(ci),
                        expanded: true,
                        rect: r2,
                    });
                    ry += row_h;
                }
            }
        }
    }
    let mut total_rows = 0usize;
    for gi in 0..cat.groups.len() {
        total_rows += 1;
        if st.groups_expanded.get(gi).copied().unwrap_or(true) {
            total_rows += cat.group_chapters.get(gi).map(Vec::len).unwrap_or(0);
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

    // 圆形节点图（自动分层布局走缓存；屏幕位置 = 主区原点 + 自动居中基准 + 用户偏移 + 世界坐标*scale）
    let zoom = st.zoom.clamp(0.5, 2.5);
    let scale = ts * zoom;
    let base_pan = centered_pan(cat, chapter_idx, main, scale);
    let eff = [base_pan[0] + st.pan[0], base_pan[1] + st.pan[1]];
    let (world, edges) = chapter_world_layout(cat, chapter_idx);
    let mut nodes: Vec<NodeCircle> = Vec::with_capacity(world.len());
    for w in &world {
        let cx = main[0] + eff[0] + (w.wx + CELL_W * 0.5) * scale;
        let cy = main[1] + eff[1] + (w.wy + NODE_R + 1.0) * scale;
        let cell = [
            main[0] + eff[0] + w.wx * scale,
            main[1] + eff[1] + w.wy * scale,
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

    // 主区左下角十字平移按钮：↑（上）←（左）◎（回中）→（右）↓（下），紧凑排布不挡节点
    let pb = 18.0 * ts;
    let pg = 2.0 * ts;
    let px0 = main[0] + 4.0;
    let py_bottom = (main[1] + main[3] - 4.0).max(main[1] + 2.0);
    let col_l = px0;
    let col_m = px0 + pb + pg;
    let col_r = px0 + (pb + pg) * 2.0;
    let row_t = (py_bottom - (pb * 3.0 + pg * 2.0)).max(main[1] + 2.0);
    let row_m = row_t + pb + pg;
    let row_b = row_m + pb + pg;
    let pan_up = [col_m, row_t, pb, pb];
    let pan_left = [col_l, row_m, pb, pb];
    let pan_center = [col_m, row_m, pb, pb];
    let pan_right = [col_r, row_m, pb, pb];
    let pan_down = [col_m, row_b, pb, pb];

    // 底栏按钮：侧边栏折叠 / 详情 / HUD 折叠
    let sb_w = 54.0 * ts;
    let side_toggle = [bottom[0], bottom[1] + 1.0, sb_w, bottom[3] - 2.0];
    let detail_btn = [
        side_toggle[0] + sb_w + 3.0,
        bottom[1] + 1.0,
        40.0 * ts,
        bottom[3] - 2.0,
    ];
    let hud_toggle = [
        bottom[0] + bottom[2] - sb_w,
        bottom[1] + 1.0,
        sb_w,
        bottom[3] - 2.0,
    ];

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

    // 回执横幅：放在顶部安全区下方，绝不遮标题/不碰原生按钮
    let bw = (sw - 136.0).clamp(140.0, 380.0).min((sw - 12.0).max(100.0));
    let bx = ((sw - bw) * 0.5).max(6.0);
    let banner = [bx, top_safe + 2.0, bw, 22.0 * ts];

    Layout {
        ts,
        row_h,
        top_safe,
        title_bar,
        panel,
        side,
        side_inner,
        side_rows,
        side_max_scroll,
        main,
        base_pan,
        nodes,
        edges,
        zoom_in,
        zoom_out,
        zoom_res,
        pan_center,
        pan_up,
        pan_down,
        pan_left,
        pan_right,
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
    if in_rect(l.pan_up, p) {
        return Some(HitTarget::PanUp);
    }
    if in_rect(l.pan_down, p) {
        return Some(HitTarget::PanDown);
    }
    if in_rect(l.pan_left, p) {
        return Some(HitTarget::PanLeft);
    }
    if in_rect(l.pan_right, p) {
        return Some(HitTarget::PanRight);
    }
    if in_rect(l.pan_center, p) {
        return Some(HitTarget::PanCenter);
    }
    if l.side[2] > 0.0 && in_rect(l.side_inner, p) {
        for r in &l.side_rows {
            if in_rect(r.rect, p) {
                if let Some(gi) = r.group {
                    return Some(HitTarget::GroupHdr(gi));
                }
                if let Some(ci) = r.chapter {
                    return Some(HitTarget::ChapterRow(ci));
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
    /// 这次按下期间发生过滚轮/滑动（触摸 Scroll 手势）。
    pub scrolled: bool,
    /// 按轴去重：某轴已由滑动平移过，该轴的拖动就不再叠加（另一轴仍可拖动平移）。
    pub scrolled_x: bool,
    pub scrolled_y: bool,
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
    /// 当前画布显示的章节（0..cat.chapters.len()）。
    pub chapter_idx: usize,
    /// 当前选中的任务（详情弹窗 / 「详情」按钮的对象）。
    pub selected_qi: usize,
    pub scroll_y: f32,
    pub side_collapsed: bool,
    /// 每个章节组的展开状态。
    pub groups_expanded: Vec<bool>,
    pub popup_qi: Option<usize>,
    /// 在自动居中基准之上的用户平移偏移；`[0,0]` = 居中。
    pub pan: [f32; 2],
    pub zoom: f32,
    /// 最近一次从设置读到的 `scroll_sensitivity`（方向按钮步长乘它）。
    pub pan_sens: f32,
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
            groups_expanded: Vec::new(),
            popup_qi: None,
            pan: [0.0, 0.0],
            zoom: 1.0,
            pan_sens: 1.0,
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
        while self.groups_expanded.len() < cat.groups.len() {
            self.groups_expanded.push(true);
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

    /// 章节汇总：`(已完成数, 总数, 代表状态)`。只读服务端快照。
    pub fn chapter_summary(&self, cat: &QuestCatalog, chapter_idx: usize) -> (usize, usize, QuestStatus) {
        let qis = chapter_quest_indices(cat, chapter_idx);
        let total = qis.len();
        let mut done = 0usize;
        let mut any_ready = false;
        let mut any_prog = false;
        for qi in &qis {
            let sc = self.view_status(cat, *qi).unwrap_or(QuestStatus::Locked);
            match sc {
                QuestStatus::Completed => done += 1,
                QuestStatus::ReadyToClaim => any_ready = true,
                QuestStatus::InProgress => any_prog = true,
                QuestStatus::Locked => {}
            }
        }
        let status = if total > 0 && done == total {
            QuestStatus::Completed
        } else if any_ready {
            QuestStatus::ReadyToClaim
        } else if any_prog || done > 0 {
            QuestStatus::InProgress
        } else {
            QuestStatus::Locked
        };
        (done, total, status)
    }

    /// 章节组汇总：`(已完成数, 总数)`。
    pub fn group_summary(&self, cat: &QuestCatalog, group_idx: usize) -> (usize, usize) {
        let qis = group_quest_indices(cat, group_idx);
        let total = qis.len();
        let done = qis
            .iter()
            .filter(|qi| self.view_status(cat, **qi) == Some(QuestStatus::Completed))
            .count();
        (done, total)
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
            scrolled: false,
            scrolled_x: false,
            scrolled_y: false,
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
        self.pan_sens = sens;
        // 兜底：触摸拖动前没收到 press（down=None）时，主区内直接按 delta 平移；
        // 落在按钮/底栏上不平移，也绝不弹详情、不误触按钮。
        if self.down.is_none() {
            let on_btn = hit_test(&l, mouse).is_some_and(|t| {
                matches!(
                    t,
                    HitTarget::ZoomIn
                        | HitTarget::ZoomOut
                        | HitTarget::ZoomRes
                        | HitTarget::PanCenter
                        | HitTarget::PanUp
                        | HitTarget::PanDown
                        | HitTarget::PanLeft
                        | HitTarget::PanRight
                        | HitTarget::SideToggle
                        | HitTarget::HudToggle
                        | HitTarget::Details
                )
            });
            if l.popup.is_none() && in_rect(l.main, mouse) && !on_btn {
                if delta[0].abs() > f32::EPSILON {
                    self.pan[0] += delta[0];
                }
                if delta[1].abs() > f32::EPSILON {
                    self.pan[1] += delta[1];
                }
            }
            return true;
        }
        if let Some(down) = &mut self.down {
            let disp = (mouse[0] - down.start_mouse[0]).hypot(mouse[1] - down.start_mouse[1]);
            down.max_disp = down.max_disp.max(disp);
            if down.max_disp >= DRAG_THRESHOLD {
                down.cancelled = true;
            }
        }
        let in_side = self.down.as_ref().map(|d| d.in_side).unwrap_or(false);
        let in_main = self.down.as_ref().map(|d| d.in_main).unwrap_or(false);
        // 按在按钮/侧栏行上的拖动不当作画布平移（阈值内仍算点击）
        let pan_ok = self
            .down
            .as_ref()
            .map(|d| matches!(d.target, None | Some(HitTarget::Node(_))))
            .unwrap_or(false);
        // 按轴去重：滑动只占用真正有分量的那个轴，另一轴仍可拖动平移。
        // （旧实现只要发生过一次轻微竖向滑动就整次按下都不再平移，导致左右拖不动）
        let (scrolled_x, scrolled_y) = self
            .down
            .as_ref()
            .map(|d| (d.scrolled_x, d.scrolled_y))
            .unwrap_or((false, false));
        if in_side && l.side_max_scroll > 0.0 && delta[1].abs() > f32::EPSILON {
            self.scroll_y = (self.scroll_y - delta[1] * sens).clamp(0.0, l.side_max_scroll);
        } else if in_main && pan_ok {
            if !scrolled_x && delta[0].abs() > f32::EPSILON {
                self.pan[0] += delta[0];
            }
            if !scrolled_y && delta[1].abs() > f32::EPSILON {
                self.pan[1] += delta[1];
            }
        }
        true
    }

    /// 以 `anchor`（屏幕坐标）为不动点缩放到 `new_zoom`。
    pub fn zoom_to(&mut self, cat: &QuestCatalog, big: bool, anchor: [f32; 2], new_zoom: f32) {
        let l = self.layout(cat, big);
        let old_scale = l.ts * self.zoom.clamp(0.5, 2.5);
        let nz = new_zoom.clamp(0.5, 2.5);
        let new_scale = l.ts * nz;
        let eff_old = [l.base_pan[0] + self.pan[0], l.base_pan[1] + self.pan[1]];
        let wx = (anchor[0] - l.main[0] - eff_old[0]) / old_scale;
        let wy = (anchor[1] - l.main[1] - eff_old[1]) / old_scale;
        let base_new = centered_pan(cat, self.chapter_idx, l.main, new_scale);
        self.pan[0] = (anchor[0] - l.main[0]) - wx * new_scale - base_new[0];
        self.pan[1] = (anchor[1] - l.main[1]) - wy * new_scale - base_new[1];
        self.zoom = nz;
    }

    /// 滚轮 / 触摸滑动：侧栏滚动列表；主画布**平移**（不再是缩放）。
    ///
    /// 手机触摸滑动会被 TouchPointer 判成 Scroll（只发 MouseWheel），因此这里必须驱动平移，
    /// 否则手指滑动会变成缩放。缩放只由右下角 − / 1:1 / + 按钮负责。
    /// 方向约定与 Android 列表一致：`scroll[1] > 0`（滚轮上推 / 手指上滑）让内容跟着手指走，
    /// 即画布向下移（`pan.y` 增大）；`scroll[0]` 同理驱动横向。
    pub fn on_scroll(
        &mut self,
        cat: &QuestCatalog,
        big: bool,
        mouse: [f32; 2],
        scroll: [f64; 2],
        sens: f32,
    ) -> bool {
        let l = self.layout(cat, big);
        self.pan_sens = sens;
        if let Some(down) = &mut self.down {
            down.max_disp = down.max_disp.max(DRAG_THRESHOLD);
            down.cancelled = true;
            if scroll[0].abs() > f64::EPSILON {
                down.scrolled_x = true;
            }
            if scroll[1].abs() > f64::EPSILON {
                down.scrolled_y = true;
            }
            down.scrolled = down.scrolled_x || down.scrolled_y;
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
            // 画布平移：内容跟随手指/滚轮（向上滑 -> 看到下面内容 -> pan.y 增大）
            let pan_step = PAN_SCROLL_STEP * sens;
            let dx = (scroll[0] as f32) * pan_step;
            let dy = (scroll[1] as f32) * pan_step;
            if dx.abs() > f32::EPSILON {
                self.pan[0] += dx;
            }
            if dy.abs() > f32::EPSILON {
                self.pan[1] += dy;
            }
        }
        true
    }

    /// 切换当前画布章节（侧栏章节行是唯一入口）：重置平移偏移（自动居中）、关闭弹窗，
    /// 并把该章节的节点图自动适配到主区内（zoom 只在超过主区时缩小，不放大）。
    pub fn select_chapter(&mut self, cat: &QuestCatalog, big: bool, ci: usize) {
        if ci >= cat.chapters.len() {
            return;
        }
        self.chapter_idx = ci;
        self.pan = [0.0, 0.0];
        self.zoom = self.fit_zoom(cat, big, ci);
        self.popup_qi = None;
        let inds = chapter_quest_indices(cat, ci);
        self.selected_qi = inds.first().copied().unwrap_or(self.selected_qi);
    }

    /// 章节默认缩放：把该章节的节点图整体放进主区（留 6px 边），上限 1.0（只缩小不放大）。
    /// 直连斜线需要更大间距（24/16），大章节在 zoom=1 下会超出主区，故切章时自动适配。
    pub fn fit_zoom(&self, cat: &QuestCatalog, big: bool, ci: usize) -> f32 {
        let ts = if big { 1.22 } else { 1.0 };
        let l = compute_layout(self.last_size[0], self.last_size[1], big, cat, self);
        let (world, _) = chapter_world_layout(cat, ci);
        if world.is_empty() {
            return 1.0;
        }
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for w in &world {
            min_x = min_x.min(w.wx);
            min_y = min_y.min(w.wy);
            max_x = max_x.max(w.wx + CELL_W);
            max_y = max_y.max(w.wy + CELL_H);
        }
        let bw = (max_x - min_x).max(1.0);
        let bh = (max_y - min_y).max(1.0);
        let avail_w = (l.main[2] - 12.0).max(40.0) / ts;
        let avail_h = (l.main[3] - 12.0).max(40.0) / ts;
        let fit = (avail_w / bw).min(avail_h / bh).min(1.0);
        fit.clamp(0.5, 1.0)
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
                let anchor = [l.main[0] + l.main[2] * 0.5, l.main[1] + l.main[3] * 0.5];
                self.zoom_to(cat, big, anchor, self.zoom * 1.2);
                (true, None)
            }
            HitTarget::ZoomOut => {
                let anchor = [l.main[0] + l.main[2] * 0.5, l.main[1] + l.main[3] * 0.5];
                self.zoom_to(cat, big, anchor, self.zoom / 1.2);
                (true, None)
            }
            HitTarget::ZoomRes => {
                self.zoom = 1.0;
                self.pan = [0.0, 0.0];
                (true, None)
            }
            HitTarget::PanCenter => {
                self.pan = [0.0, 0.0];
                (true, None)
            }
            // 四向平移按钮：每次点击按固定步长（乘 scroll_sensitivity）平移 pan。
            // 方向语义：箭头 = 视口移动方向（看向哪边），内容向反方向移动，
            // 与拖动/滑动一致（向上看 -> 内容下移 -> pan.y 增大）。
            HitTarget::PanUp => {
                self.pan[1] += PAN_BTN_STEP * self.pan_sens.max(0.1);
                (true, None)
            }
            HitTarget::PanDown => {
                self.pan[1] -= PAN_BTN_STEP * self.pan_sens.max(0.1);
                (true, None)
            }
            HitTarget::PanLeft => {
                self.pan[0] += PAN_BTN_STEP * self.pan_sens.max(0.1);
                (true, None)
            }
            HitTarget::PanRight => {
                self.pan[0] -= PAN_BTN_STEP * self.pan_sens.max(0.1);
                (true, None)
            }
            HitTarget::GroupHdr(gi) => {
                while self.groups_expanded.len() <= gi {
                    self.groups_expanded.push(true);
                }
                let was = self.groups_expanded[gi];
                self.groups_expanded[gi] = !was;
                let name = cat.groups.get(gi).cloned().unwrap_or_default();
                let word = if was { "已折叠章节组" } else { "已展开章节组" };
                self.push_banner(format!("{word}：{name}"), true, now);
                (true, None)
            }
            HitTarget::ChapterRow(ci) => {
                // 章节行是切换画布的唯一入口：只切画布，绝不弹详情弹窗。
                let name = cat.chapters.get(ci).cloned().unwrap_or_default();
                self.select_chapter(cat, big, ci);
                self.push_banner(format!("已切换到章节：{name}"), true, now);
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
                let is_submit = cat
                    .quests
                    .get(qi)
                    .map(|q| q.objective.kind == ObjType::SubmitItem)
                    .unwrap_or(false);
                let short = short_quest_id(&qid).to_string();
                match self.view_status(cat, qi) {
                    Some(QuestStatus::Completed) => {
                        self.push_banner(format!("「{title}」的奖励已经领取过了"), false, now);
                        (true, None)
                    }
                    Some(QuestStatus::Locked) => {
                        self.push_banner(format!("任务「{title}」尚未解锁"), false, now);
                        (true, None)
                    }
                    Some(QuestStatus::InProgress) if is_submit => {
                        // 提交型任务：目标未完成 -> 按钮是「提交物品」
                        self.push_banner(format!("正在请求提交：{title}…"), true, now);
                        (true, Some(UiEffect::RawCommand(format!("/quest submit {short}"))))
                    }
                    Some(QuestStatus::InProgress) => {
                        self.push_banner(format!("任务「{title}」目标尚未达成"), false, now);
                        (true, None)
                    }
                    _ => {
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
    const OK_WORDS: [&str; 12] = [
        "已领取",
        "正在追踪",
        "已取消追踪",
        "目标达成",
        "已到账",
        "已展开章节",
        "已折叠章节",
        "已切换到章节",
        "总进度",
        "已提交物品",
        "正在请求提交",
        "正在请求领取",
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

pub fn clear_transient_on_open(big: bool) {
    if let Ok(mut st) = ui_state().lock() {
        st.down = None;
        st.banner = None;
        st.popup_qi = None;
        let cat = catalog();
        st.sync_catalog_defaults(cat);
        // 开屏时把当前章节的节点图自动适配到主区内（只缩小不放大），
        // 否则节点多的章节在 zoom=1 下会跑到主区外。
        st.zoom = st.fit_zoom(cat, big, st.chapter_idx);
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

/// 节点中心图标策略：**任何状态都画物品图标**（未解锁也不替换成大锁），只在右下角叠小徽章。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeKind {
    Lock,
    Check,
    None,
}

pub fn node_icon_plan(status: QuestStatus) -> (bool, BadgeKind) {
    match status {
        QuestStatus::Locked => (true, BadgeKind::Lock),
        QuestStatus::Completed => (true, BadgeKind::Check),
        _ => (true, BadgeKind::None),
    }
}

/// 侧栏 / 节点统一的进度文案：`100%` / `8/8` / `0/10`。
/// 详情弹窗奖励区要画的文字行（纯逻辑，便于单测保证不出现 `minecraft:` 原始 id、不超行数）。
/// 第 1 行是奖励内容，后续行是池子说明与「（已领取）」。
pub fn popup_reward_lines(rw: &Reward, rewarded: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    match rw {
        Reward::Item { .. } | Reward::Xp { .. } => {
            out.push(rw.summary());
        }
        Reward::Random { rolls, pool } => {
            out.push(format!("随机奖励（{} 选 {}）", pool.len(), (*rolls).max(1)));
            let mut names: Vec<String> = pool
                .iter()
                .take(2)
                .map(|e| format!("{} x{}", label_of_item_id(&e.item), e.count))
                .collect();
            if pool.len() > 2 {
                names.push("…".to_string());
            }
            if !names.is_empty() {
                out.push(format!("可能：{}", names.join("、")));
            }
        }
    }
    if rewarded {
        out.push("（已领取）".to_string());
    }
    out
}

/// 奖励区图标矩形（相对奖励框）：用于几何单测确认「已领取」不压图标。
pub fn popup_reward_icon_rect(rew_box: [f32; 4], ts: f32) -> [f32; 4] {
    [rew_box[0] + 4.0, rew_box[1] + 17.0 * ts, 16.0 * ts, 16.0 * ts]
}

/// 奖励区文字列起点 x（图标右侧）。
pub fn popup_reward_text_x(rew_box: [f32; 4], ts: f32) -> f32 {
    rew_box[0] + 4.0 + 16.0 * ts + 4.0
}

/// 节点/弹窗进度文案：提交型任务在已解锁未完成时显示「待提交」（进度由服务端背包校验决定）。
pub fn progress_label_for(q: &Quest, s: QuestStatus, cur: u32) -> String {
    if q.objective.kind == ObjType::SubmitItem {
        return match s {
            QuestStatus::Completed | QuestStatus::ReadyToClaim => "100%".to_string(),
            QuestStatus::Locked => format!("0/{}", q.objective.count),
            QuestStatus::InProgress => "待提交".to_string(),
        };
    }
    progress_label(s, cur, q.objective.count)
}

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

/// 两点直连端口：按两节点连线方向，在两圆周边缘取点（不进圆内）。
/// 返回 `(源端口, 目标端口)`；同层水平连接时退化为左右正对端口。
pub fn direct_ports(a: [f32; 2], b: [f32; 2], ra: f32, rb: f32) -> ([f32; 2], [f32; 2]) {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = dx.hypot(dy);
    if len <= 0.01 {
        return ([a[0] + ra, a[1]], [b[0] - rb, b[1]]);
    }
    let ux = dx / len;
    let uy = dy / len;
    (
        [a[0] + ux * ra, a[1] + uy * ra],
        [b[0] - ux * rb, b[1] - uy * rb],
    )
}

/// 直连路径：源端口 -> 目标端口前留出末端箭头位置，**永远单段**（水平/竖直/斜向都一条直线）。
pub fn belt_route(start: [f32; 2], end_port: [f32; 2], arrow: f32) -> Vec<([f32; 2], [f32; 2])> {
    let dx = end_port[0] - start[0];
    let dy = end_port[1] - start[1];
    let len = dx.hypot(dy);
    let end = if len <= 0.01 {
        end_port
    } else {
        [end_port[0] - dx / len * arrow, end_port[1] - dy / len * arrow]
    };
    vec![(start, end)]
}

/// 运输带一段：底带 + 两侧挡边 + 沿通路方向连续的人字形箭头
/// （横段朝右、竖段朝下，随段轴向自动转向）。人字箭头可跳过两端 `margin` 像素，
/// 给转角连接块与端口接头留位。返回本段人字箭头数量（测试用）。
pub fn belt_segment(
    d: &mut dyn DrawContext,
    a: [f32; 2],
    b: [f32; 2],
    width: f32,
    colors: (u32, u32, u32),
    margin: [f32; 2],
    ext: [bool; 2],
) -> usize {
    let (band, chev, edge) = colors;
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = dx.hypot(dy);
    if len <= 0.5 {
        return 0;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;
    let hw = width * 0.5;
    // 带体：内部接缝端各多伸出半个带宽，交给转角连接块盖住；端口端不外伸（不穿节点）
    let e0 = if ext[0] { hw } else { 0.0 };
    let e1 = if ext[1] { hw } else { 0.0 };
    let a2 = [a[0] - ux * e0, a[1] - uy * e0];
    let b2 = [b[0] + ux * e1, b[1] + uy * e1];
    stroke_line(d, a2, b2, width, band);
    // 两侧弱挡边（细线，弱化管道感）
    let ew = (width * 0.12).clamp(0.8, 2.0);
    stroke_line(
        d,
        [a2[0] + px * hw, a2[1] + py * hw],
        [b2[0] + px * hw, b2[1] + py * hw],
        ew,
        edge,
    );
    stroke_line(
        d,
        [a2[0] - px * hw, a2[1] - py * hw],
        [b2[0] - px * hw, b2[1] - py * hw],
        ew,
        edge,
    );
    // 沿轴向连续人字形箭头：翼展垂直于通路，尖端朝通路前进方向
    let step = (width * 1.7).clamp(9.0, 16.0);
    let cw = width * 0.62; // 箭头纵深
    let ch = width * 0.72; // 翼展
    let sw = (width * 0.16).clamp(1.0, 2.2);
    let t0 = margin[0].max(0.0);
    let t1 = len - margin[1].max(0.0);
    let mut t = t0 + step * 0.5;
    let mut n = 0usize;
    while t < t1 - 2.0 {
        let cx = a[0] + ux * t;
        let cy = a[1] + uy * t;
        let bx = cx - ux * cw;
        let by = cy - uy * cw;
        let tip = [cx + ux * cw * 0.35, cy + uy * cw * 0.35];
        let w1 = [bx + px * ch * 0.5, by + py * ch * 0.5];
        let w2 = [bx - px * ch * 0.5, by - py * ch * 0.5];
        stroke_line(d, w1, tip, sw, chev);
        stroke_line(d, w2, tip, sw, chev);
        n += 1;
        t += step;
    }
    n
}

/// 画一条完整的直连运输带（源端口 -> 目标端口）：一条直线带体 + 两侧弱挡边
/// + 沿带子方向连续的人字箭头 + 末端箭头。
/// `start_port` / `end_port` 都是两节点圆周边缘点（不穿进节点）；
/// 不再画圆形接头块，带体从端口平滑连续到箭头端。
/// 返回人字箭头总数（测试用）。
pub fn draw_belt_edge(
    d: &mut dyn DrawContext,
    start_port: [f32; 2],
    end_port: [f32; 2],
    width: f32,
    arrow_sz: f32,
    colors: (u32, u32, u32),
) -> usize {
    let segs = belt_route(start_port, end_port, arrow_sz);
    if segs.is_empty() {
        return 0;
    }
    let mut chevrons = 0usize;
    // 1) 带体 + 弱挡边 + 连续人字箭头（端口端不外伸，绝不穿节点）
    for (p0, p1) in segs.iter() {
        chevrons += belt_segment(d, *p0, *p1, width, colors, [0.0, 0.0], [false, false]);
    }
    // 2) 末端箭头：沿带子方向，尖端落在目标端口前一点（不压节点文字）
    let last = segs[segs.len() - 1];
    let dir = [last.1[0] - last.0[0], last.1[1] - last.0[1]];
    let dlen = dir[0].hypot(dir[1]);
    let dvec = if dlen > 0.001 {
        [dir[0] / dlen, dir[1] / dlen]
    } else {
        [1.0, 0.0]
    };
    let tip = [
        last.1[0] + dvec[0] * (arrow_sz - 0.5),
        last.1[1] + dvec[1] * (arrow_sz - 0.5),
    ];
    arrow_head(d, tip, dvec, arrow_sz, colors.2);
    chevrons
}

/// 锁图标（未解锁徽章 / 侧栏小图标）。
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

/// 勾图标（已完成徽章：两个旋转 quad 合成对勾）。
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

/// 节点右下角徽章（小圆 + 图标）。`BadgeKind::None` 不画。
fn draw_node_badge(d: &mut dyn DrawContext, center: [f32; 2], r: f32, badge: BadgeKind, ts: f32) {
    match badge {
        BadgeKind::None => {}
        BadgeKind::Check => {
            fill_circle(d, center[0], center[1], r, 0xFF0F2417);
            stroke_circle(
                d,
                center[0],
                center[1],
                r,
                (r - 1.2 * ts).max(1.0),
                COL_RING_DONE,
                12,
            );
            draw_check_icon(d, center, r * 1.5, COL_RING_DONE);
        }
        BadgeKind::Lock => {
            fill_circle(d, center[0], center[1], r, 0xFF12161E);
            stroke_circle(
                d,
                center[0],
                center[1],
                r,
                (r - 1.2 * ts).max(1.0),
                COL_RING_LOCKED,
                12,
            );
            draw_lock_icon(d, center, r * 1.55, COL_MUTED);
        }
    }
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
    let chapter_sums: Vec<(usize, usize, QuestStatus)> = (0..cat.chapters.len())
        .map(|ci| st_ui.chapter_summary(cat, ci))
        .collect();
    let group_sums: Vec<(usize, usize)> = (0..cat.groups.len())
        .map(|gi| st_ui.group_summary(cat, gi))
        .collect();
    let banner_clone = st_ui
        .banner_tick(crate::CLIENT_TICK.load(std::sync::atomic::Ordering::Relaxed))
        .cloned();
    drop(st_ui);

    d.fill([0.0, 0.0, sw, sh], COL_BACKDROP);

    // ---- 顶部安全区：居中「章节组 · 章节」标题（避开左上 H/... 与右上 Back）----
    if l.top_safe > 0.0 {
        draw_panel(d, l.title_bar, COL_PANEL, COL_PANEL_EDGE);
        let title_txt = chapter_title(cat, cur_chapter);
        draw_centered_text(d, l.title_bar, &title_txt, l.ts * 0.92, COL_ACCENT);
    }

    draw_panel(d, l.panel, COL_PANEL, COL_PANEL_EDGE);

    // ---- 侧边栏（只有章节组 + 章节；绝不列单个任务）----
    if !side_collapsed {
        draw_panel(d, l.side, COL_TRACK, COL_PANEL_EDGE);
        let si = l.side_inner;
        let rows_c = l.side_rows.clone();
        let _ = d.with_scissor(si, &mut |ld: &mut dyn DrawContext| {
            for row in &rows_c {
                if !intersects_vert(si[1], si[3], row.rect[1], row.rect[3]) {
                    continue;
                }
                if let Some(gi) = row.group {
                    ld.fill(row.rect, COL_GROUP);
                    let mark = if row.expanded { "▾ " } else { "▸ " };
                    let name = cat.groups.get(gi).map(String::as_str).unwrap_or("章节组");
                    let (done, total) = group_sums.get(gi).copied().unwrap_or((0, 0));
                    let prog = format!("{done}/{total}");
                    let pts = l.ts * 0.78;
                    let pw = ld.text_width(&prog) * pts;
                    let txt = fit_scaled(
                        ld,
                        &format!("{mark}{name}"),
                        row.rect[2] - pw - 8.0,
                        l.ts * 0.86,
                    );
                    ld.text_scaled(
                        &txt,
                        [
                            row.rect[0] + 3.0,
                            row.rect[1] + (row.rect[3] - 9.0 * l.ts * 0.86) * 0.5,
                        ],
                        l.ts * 0.86,
                        COL_ACCENT,
                        false,
                    );
                    ld.text_scaled(
                        &prog,
                        [
                            row.rect[0] + row.rect[2] - pw - 3.0,
                            row.rect[1] + (row.rect[3] - 9.0 * pts) * 0.5,
                        ],
                        pts,
                        COL_MUTED,
                        false,
                    );
                } else if let Some(ci) = row.chapter {
                    let active = ci == cur_chapter;
                    let (done, total, cstatus) =
                        chapter_sums.get(ci).copied().unwrap_or((0, 0, QuestStatus::Locked));
                    ld.fill(row.rect, if active { COL_ROW_SEL } else { COL_CHAPTER });
                    if active {
                        ld.fill([row.rect[0], row.rect[1], 2.0, row.rect[3]], COL_ACCENT);
                    }
                    // 章节图标（取章节内第一个任务的图标；失败用状态色方块）
                    let icon_sz = 12.0 * l.ts;
                    let ix = row.rect[0] + 4.0;
                    let iy = row.rect[1] + (row.rect[3] - icon_sz) * 0.5;
                    let first_qi = chapter_quest_indices(cat, ci).first().copied();
                    let drew = first_qi
                        .and_then(|qi| cat.quests.get(qi))
                        .and_then(quest_icon)
                        .map(|iid| draw_item_icon(host, ld, &iid, [ix, iy], icon_sz))
                        .unwrap_or(false);
                    if !drew {
                        draw_placeholder(
                            ld,
                            [ix, iy, icon_sz, icon_sz],
                            0xFF33405A,
                            ring_color(cstatus),
                        );
                    }
                    let pts = l.ts * 0.78;
                    let prog = format!("{done}/{total}");
                    let pw = ld.text_width(&prog) * pts;
                    let tx = ix + icon_sz + 3.0;
                    let name_w = (row.rect[0] + row.rect[2] - pw - tx - 4.0).max(14.0);
                    let name = cat.chapters.get(ci).map(String::as_str).unwrap_or("章节");
                    let title = fit_scaled(ld, name, name_w, l.ts * 0.86);
                    ld.text_scaled(
                        &title,
                        [
                            tx,
                            row.rect[1] + (row.rect[3] - 9.0 * l.ts * 0.86) * 0.5,
                        ],
                        l.ts * 0.86,
                        if active { COL_ACCENT } else { status_color(cstatus) },
                        false,
                    );
                    ld.text_scaled(
                        &prog,
                        [
                            row.rect[0] + row.rect[2] - pw - 3.0,
                            row.rect[1] + (row.rect[3] - 9.0 * pts) * 0.5,
                        ],
                        pts,
                        status_color(cstatus),
                        false,
                    );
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

    // ---- 主区：运输带依赖线 + 圆形节点（只画视窗内节点）----
    draw_panel(d, l.main, COL_TRACK, COL_PANEL_EDGE);
    let mi = l.main;
    let nodes_c = l.nodes.clone();
    let edges_c = l.edges.clone();
    let zoom_now = {
        let g = ui_state().lock();
        g.map(|s| s.zoom.clamp(0.5, 2.5)).unwrap_or(1.0)
    };
    let node_scale = l.ts * zoom_now;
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
        // 运输带连线（两点直连）：细底带 + 连续人字箭头 + 末端箭头；完成绿、追踪金、未完成灰
        let belt_w = (7.0 * node_scale).clamp(4.0, 13.0);
        let arrow_sz = (6.5 * node_scale).clamp(4.0, 12.0);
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
            let kind = edge_kind(done, on_path);
            let colors = edge_colors(kind);
            let (start, end) = direct_ports(
                a.center,
                b.center,
                a.radius + 1.0,
                b.radius + 1.0,
            );
            draw_belt_edge(md, start, end, belt_w, arrow_sz, colors);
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

            // 中心图标：任何状态都画物品图标（未解锁不替换成大锁），只在右下角叠小徽章
            let (show_icon, badge) = node_icon_plan(status);
            let icon_sz = n.radius * 1.12;
            let iat = [n.center[0] - icon_sz * 0.5, n.center[1] - icon_sz * 0.5];
            let drew = if show_icon {
                quest_icon(q)
                    .map(|iid| draw_item_icon(host, md, &iid, iat, icon_sz))
                    .unwrap_or(false)
            } else {
                false
            };
            if !drew {
                draw_placeholder(
                    md,
                    [iat[0], iat[1], icon_sz, icon_sz],
                    if status == QuestStatus::Locked { 0xFF232A38 } else { 0xFF33405A },
                    rcol,
                );
                if status == QuestStatus::ReadyToClaim {
                    let mw = md.text_width("!") * l.ts;
                    md.text_scaled(
                        "!",
                        [n.center[0] - mw * 0.5, n.center[1] - 4.5 * l.ts],
                        l.ts,
                        rcol,
                        false,
                    );
                }
            }
            // 右下角小徽章（锁 / 勾）
            let br = (n.radius * 0.38).max(5.0);
            let bc = [
                n.center[0] + n.radius * 0.64,
                n.center[1] + n.radius * 0.64,
            ];
            draw_node_badge(md, bc, br, badge, l.ts);

            // 下方两行：标题 + 进度（百分比 / 分数）
            // 标签宽度封顶 NODE_LABEL_W（世界 px 的 44*node_scale）：直连斜线需要走廊，
            // 标签太宽会被别条斜线压住（几何单测 `direct_edges_clear_nodes_and_labels` 锁住）。
            // 字号也跟 node_scale 一起缩放（zoom<1 时文字变小），否则缩小时文字世界尺寸变大又会撞上斜线。
            let label_w = (n.cell[2] - 4.0).min(NODE_LABEL_W * node_scale);
            let t_scale = node_scale * 0.76;
            let title = fit_scaled(md, &q.title, label_w, t_scale);
            let tcol = if status == QuestStatus::Locked { COL_DIM } else { COL_TEXT };
            let tw = md.text_width(&title) * t_scale;
            let ty = n.center[1] + n.radius + 1.5 * node_scale;
            md.text_scaled(
                &title,
                [n.center[0] - tw * 0.5, ty],
                t_scale,
                tcol,
                false,
            );
            let pl = progress_label_for(q, status, cur);
            let p_ts = node_scale * 0.72;
            let pw = md.text_width(&pl) * p_ts;
            md.text_scaled(
                &pl,
                [n.center[0] - pw * 0.5, ty + 10.0 * node_scale],
                p_ts,
                rcol,
                false,
            );
        }
    });

    // 画布按钮：左下 ↑↓←→ + ◎ 回中，右下 − / 1:1 / + 缩放
    let draws_btn = |d: &mut dyn DrawContext, r: [f32; 4], label: &str, hot: bool| {
        draw_panel(d, r, if hot { COL_BTN_GOLD } else { COL_BTN }, COL_PANEL_EDGE);
        draw_centered_text(d, r, label, l.ts * 0.9, COL_TEXT);
    };
    let arrow_ts = l.ts * 0.78;
    for (rect, arrow) in [
        (l.pan_up, "↑"),
        (l.pan_down, "↓"),
        (l.pan_left, "←"),
        (l.pan_right, "→"),
    ] {
        let hot = mouse_in(mouse, rect);
        draw_panel(d, rect, if hot { COL_BTN_GOLD } else { COL_BTN }, COL_PANEL_EDGE);
        draw_centered_text(d, rect, arrow, arrow_ts, COL_TEXT);
    }
    draws_btn(d, l.pan_center, "◎", mouse_in(mouse, l.pan_center));

    // 缩放按钮（主区右下角）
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

    // ---- 详情弹窗（左右分栏 + 描述换行 + 领取 / 置顶追踪 / 返回）----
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

                // 左右分栏：任务目标 | 任务奖励（两框等高对齐，含随机奖励说明与「已领取」行）
                let col_w = (pw - 6.0) * 0.5;
                let box_h = 58.0 * l.ts;
                let obj_box = [px, y, col_w, box_h];
                let rew_box = [px + col_w + 6.0, y, col_w, box_h];
                draw_panel(d, obj_box, COL_TRACK, COL_PANEL_EDGE);
                draw_panel(d, rew_box, COL_TRACK, COL_PANEL_EDGE);

                d.text_scaled("任务目标", [obj_box[0] + 4.0, obj_box[1] + 3.0], l.ts * 0.82, COL_MUTED, false);
                let obj_icon_sz = 16.0 * l.ts;
                let oy = obj_box[1] + 17.0 * l.ts;
                let mut obj_drew = false;
                if let Some(item_id) = quest_icon(q) {
                    obj_drew = draw_item_icon(host, d, &item_id, [obj_box[0] + 4.0, oy], obj_icon_sz);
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
                } else if q.objective.kind == ObjType::SubmitItem {
                    format!("待提交 · 需要 {}", q.objective.count)
                } else {
                    format!("{}/{}", cur, q.objective.count)
                };
                let ox = obj_box[0] + 4.0 + obj_icon_sz + 4.0;
                let ol1 = fit_scaled(
                    d,
                    &format!("{}：{}", q.objective.kind.word(), objective_label(q.objective.kind, &q.objective.target)),
                    obj_box[0] + col_w - ox - 3.0,
                    l.ts * 0.85,
                );
                d.text_scaled(&ol1, [ox, oy], l.ts * 0.85, COL_TEXT, false);
                let ol2 = fit_scaled(d, &obj_txt, obj_box[0] + col_w - ox - 3.0, l.ts * 0.85);
                d.text_scaled(&ol2, [ox, oy + 11.0 * l.ts], l.ts * 0.85, status_color(status), false);

                d.text_scaled("任务奖励", [rew_box[0] + 4.0, rew_box[1] + 3.0], l.ts * 0.82, COL_MUTED, false);
                let rew_icon_at = popup_reward_icon_rect(rew_box, l.ts);
                let rew_icon_pos = [rew_icon_at[0], rew_icon_at[1]];
                let rew_text_x = popup_reward_text_x(rew_box, l.ts);
                let rew_text_w = (rew_box[0] + col_w - rew_text_x - 3.0).max(20.0);
                let rewarded = st.map(|s| s.rewarded.contains(&q.id)).unwrap_or(false);
                let lines = popup_reward_lines(&q.reward, rewarded);

                // 图标：物品奖励/随机池首项画图标，经验奖励不画
                let icon_item: Option<String> = match &q.reward {
                    Reward::Item { item, .. } => Some(item.clone()),
                    Reward::Random { pool, .. } => pool.first().map(|e| e.item.clone()),
                    Reward::Xp { .. } => None,
                };
                if let Some(item) = icon_item.as_deref() {
                    let drew = draw_item_icon(host, d, item, rew_icon_pos, obj_icon_sz);
                    if !drew {
                        draw_placeholder(
                            d,
                            [rew_icon_at[0], rew_icon_at[1], obj_icon_sz, obj_icon_sz],
                            0xFF33405A,
                            COL_PANEL_EDGE,
                        );
                    }
                }

                // 文字列：从图标右侧起，第 2/3 行全部从文字列 x 开始，绝不压图标
                let mut ry = oy;
                let mut row_i = 0usize;
                for line in &lines {
                    let is_flag = line.starts_with("（已领取");
                    let col = if is_flag { COL_MUTED } else { COL_ACCENT };
                    let fs = if is_flag { l.ts * 0.8 } else { l.ts * 0.85 };
                    let maxw = if icon_item.is_none() {
                        (rew_box[0] + col_w - (rew_box[0] + 4.0) - 3.0).max(20.0)
                    } else {
                        rew_text_w
                    };
                    let tx = if icon_item.is_none() { rew_box[0] + 4.0 } else { rew_text_x };
                    let fit = fit_scaled(d, line, maxw, fs);
                    d.text_scaled(&fit, [tx, ry], fs, col, false);
                    ry += 11.0 * l.ts;
                    row_i += 1;
                    if row_i >= 3 {
                        break;
                    }
                }
                y += 62.0 * l.ts;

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
                let claim_label = if status == QuestStatus::Completed {
                    "已领取"
                } else if q.objective.kind == ObjType::SubmitItem
                    && status == QuestStatus::InProgress
                {
                    "提交物品"
                } else {
                    "领取奖励"
                };
                draw_centered_text(
                    d,
                    pop.claim,
                    claim_label,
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

    // ---- 顶部回执横幅（2.5 秒；成功绿 / 失败红字）----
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
        // 与开屏一致：把当前章节自动适配进主区
        st.zoom = st.fit_zoom(cat, false, st.chapter_idx);
        st
    }

    #[test]
    fn panel_below_top_safe_area_and_title_centered() {
        let cat = catalog();
        for big in [false, true] {
            let st = fresh_state(cat);
            let l = st.layout(cat, big);
            // 顶部安全区：面板、侧栏、画布都从安全区下方开始，避开 H/... 与 Back
            assert!(l.top_safe >= 24.0, "顶部安全区高度应 >= 24px，实际 {}", l.top_safe);
            assert!(l.panel[1] >= l.top_safe, "面板不得侵入顶部安全区");
            assert!(l.side[1] >= l.top_safe, "侧栏不得侵入顶部安全区");
            assert!(l.main[1] >= l.top_safe, "画布不得侵入顶部安全区");
            // 标题栏在安全区内且水平居中
            assert!(l.title_bar[1] >= 0.0 && l.title_bar[1] + l.title_bar[3] <= l.top_safe + 0.01);
            let tc = l.title_bar[0] + l.title_bar[2] * 0.5;
            assert!((tc - 555.0 * 0.5).abs() <= 1.0, "标题应水平居中，实际 {tc}");
            // 标题避开左右角：左右安全内边距 >= 40px
            assert!(l.title_bar[0] >= 40.0, "标题栏左侧须给 H/... 留位");
            assert!(555.0 - (l.title_bar[0] + l.title_bar[2]) >= 40.0, "标题栏右侧须给 Back 留位");
            // 回执横幅在安全区下方，不遮标题
            assert!(l.banner[1] >= l.top_safe, "横幅不得遮标题");
            // 面板铺满到屏幕底部
            assert!(l.panel[1] + l.panel[3] >= 256.0 - 8.0, "底部不得留大片黑边");
            // 主画布尽量大
            assert!(l.main[2] > l.panel[2] * 0.65, "主画布应尽量大");
            assert!(l.main[3] > l.panel[3] * 0.70, "主画布高度应尽量大");
            // 底栏紧凑
            assert!(l.bottom[3] <= 30.0, "底栏应紧凑");
        }
        // 标题文案为「组 · 章节」
        let t0 = chapter_title(cat, 0);
        assert!(t0.contains(cat.chapters[0].as_str()), "标题应含章节名：{t0}");
        assert!(t0.contains(cat.chapter_group[0].as_str()), "标题应含组名：{t0}");
    }

    #[test]
    fn sidebar_lists_only_groups_and_chapters() {
        let cat = catalog();
        let st = fresh_state(&cat);
        let l0 = st.layout(&cat, false);
        // 行数 = 组数 + 展开组下的章节数；绝无任务行
        assert_eq!(l0.side_rows.len(), cat.groups.len() + cat.chapters.len());
        for r in &l0.side_rows {
            assert!(r.group.is_some() || r.chapter.is_some(), "侧栏行只能是组或章节");
        }
        // 每个组头都能找到，每个章节行都能找到
        let groups: Vec<usize> = l0.side_rows.iter().filter_map(|r| r.group).collect();
        let chaps: Vec<usize> = l0.side_rows.iter().filter_map(|r| r.chapter).collect();
        assert_eq!(groups, (0..cat.groups.len()).collect::<Vec<_>>());
        assert_eq!(chaps, (0..cat.chapters.len()).collect::<Vec<_>>());
        // 侧栏收窄到紧凑宽度
        assert!(l0.side[2] <= 136.0 && l0.side[2] >= 84.0, "侧栏须为紧凑宽度");
    }

    #[test]
    fn group_header_toggles_collapse_without_changing_chapter_or_popup() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let l0 = st.layout(&cat, false);
        let gh = l0
            .side_rows
            .iter()
            .find(|r| r.group == Some(0))
            .cloned()
            .expect("应有组头");
        let p = center(gh.rect);
        st.on_press(&cat, false, p);
        let (_c, eff) = st.on_release(&cat, false, p, 100);
        assert!(eff.is_none());
        assert_eq!(st.groups_expanded[0], false, "组头应折叠该组");
        assert!(st.popup_qi.is_none(), "组头点击不得弹详情");
        let l1 = st.layout(&cat, false);
        let ch0_n = cat.group_chapters[0].len();
        assert_eq!(l1.side_rows.len(), cat.groups.len() + cat.chapters.len() - ch0_n);
        // 折叠组后该组章节行消失
        let first_chapter_in_group0 = cat.group_chapters[0][0];
        assert!(l1.side_rows.iter().all(|r| r.chapter != Some(first_chapter_in_group0)));
        // 再点展开
        st.on_press(&cat, false, p);
        st.on_release(&cat, false, p, 110);
        assert_eq!(st.groups_expanded[0], true);
        assert_eq!(st.layout(&cat, false).side_rows.len(), cat.groups.len() + cat.chapters.len());
    }

    #[test]
    fn chapter_row_switches_canvas_and_never_opens_popup() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        assert_eq!(st.chapter_idx, 0);
        let l0 = st.layout(&cat, false);
        let row = l0
            .side_rows
            .iter()
            .find(|r| r.chapter == Some(1))
            .cloned()
            .expect("应有章节 1 行");
        let p = center(row.rect);
        st.on_press(&cat, false, p);
        let (_c, eff) = st.on_release(&cat, false, p, 200);
        assert!(eff.is_none());
        assert_eq!(st.chapter_idx, 1, "点击章节行应切换当前画布章节");
        assert!(st.popup_qi.is_none(), "点击章节行绝不打开任务详情弹窗");
        // 画布节点切换到该章节的任务
        let l1 = st.layout(&cat, false);
        let want: BTreeSet<usize> = chapter_quest_indices(&cat, 1).into_iter().collect();
        let got: BTreeSet<usize> = l1.nodes.iter().map(|n| n.qi).collect();
        assert_eq!(got, want, "画布应显示章节 1 的全部任务节点");
        assert!(want.len() >= 4, "章节内应有 4~8 个任务节点");
        // 点节点才弹详情
        let n0 = l1.nodes[0].clone();
        st.on_press(&cat, false, n0.center);
        st.on_release(&cat, false, n0.center, 210);
        assert_eq!(st.popup_qi, Some(n0.qi), "点画布节点才打开详情弹窗");
        // 弹窗打开时点弹窗外关闭，不误触底层
        let l2 = st.layout(&cat, false);
        let outside = [l2.main[0] + 3.0, l2.main[1] + l2.main[3] - 3.0];
        st.on_press(&cat, false, outside);
        let (_c2, eff2) = st.on_release(&cat, false, outside, 220);
        assert!(eff2.is_none());
        assert!(st.popup_qi.is_none(), "点弹窗外应关闭弹窗");
        // 底栏「详情」按钮打开选中任务的弹窗
        let det = center(st.layout(&cat, false).detail_btn);
        st.on_press(&cat, false, det);
        st.on_release(&cat, false, det, 230);
        assert_eq!(st.popup_qi, Some(st.selected_qi), "详情按钮应打开选中任务的弹窗");
    }

    #[test]
    fn chapter_switch_recenters_and_has_four_to_eight_nodes() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        for ci in 0..cat.chapters.len() {
            st.select_chapter(&cat, false, ci);
            let l = st.layout(&cat, false);
            assert_eq!(l.nodes.len(), chapter_quest_indices(&cat, ci).len());
            assert!(l.nodes.len() >= 4 && l.nodes.len() <= 8, "每章 4~8 个节点，章节 {ci} 实际 {}", l.nodes.len());
            // 切章后默认居中：节点包围盒中心 ≈ 主区中心
            let mut min_x = f32::MAX;
            let mut max_x = f32::MIN;
            let mut min_y = f32::MAX;
            let mut max_y = f32::MIN;
            for n in &l.nodes {
                min_x = min_x.min(n.cell[0]);
                max_x = max_x.max(n.cell[0] + n.cell[2]);
                min_y = min_y.min(n.cell[1]);
                max_y = max_y.max(n.cell[1] + n.cell[3]);
            }
            let cx = (min_x + max_x) * 0.5;
            let cy = (min_y + max_y) * 0.5;
            let mcx = l.main[0] + l.main[2] * 0.5;
            let mcy = l.main[1] + l.main[3] * 0.5;
            assert!((cx - mcx).abs() <= 2.0, "章节 {ci} 画布应水平居中，差 {}", (cx - mcx).abs());
            assert!((cy - mcy).abs() <= 2.0, "章节 {ci} 画布应垂直居中，差 {}", (cy - mcy).abs());
            // 节点不重叠
            for i in 0..l.nodes.len() {
                for j in i + 1..l.nodes.len() {
                    let dx = l.nodes[i].center[0] - l.nodes[j].center[0];
                    let dy = l.nodes[i].center[1] - l.nodes[j].center[1];
                    assert!(
                        dx.hypot(dy) >= l.nodes[i].radius + l.nodes[j].radius,
                        "圆形节点不得重叠 chapter={ci}"
                    );
                }
            }
        }
    }

    #[test]
    fn direct_graph_fits_main_area_after_chapter_switch() {
        // 直连斜线需要更大间距（24/16），大章节 zoom=1 会超出主区：切章后应自动适配到主区内。
        let cat = catalog();
        let mut st = fresh_state(&cat);
        for ci in 0..cat.chapters.len() {
            st.select_chapter(&cat, false, ci);
            assert!(st.zoom <= 1.0 && st.zoom >= 0.5, "zoom 应在 0.5~1.0，实际 {}", st.zoom);
            let l = st.layout(&cat, false);
            for n in &l.nodes {
                assert!(
                    n.cell[0] >= l.main[0] - 0.5 && n.cell[0] + n.cell[2] <= l.main[0] + l.main[2] + 0.5,
                    "章节 {ci} 节点超出主区水平范围"
                );
                // 标签两行在节点下方（约 20*node_scale），同样要留在主区内
                assert!(
                    n.cell[1] >= l.main[1] - 0.5,
                    "章节 {ci} 节点超出主区上沿"
                );
                assert!(
                    n.cell[1] + n.cell[3] <= l.main[1] + l.main[3] + 22.0,
                    "章节 {ci} 节点超出主区下沿"
                );
            }
        }
        // 1:1 按钮仍能把缩放复位到 1.0
        st.select_chapter(&cat, false, 3);
        let zres = center(st.layout(&cat, false).zoom_res);
        st.on_press(&cat, false, zres);
        st.on_release(&cat, false, zres, 700);
        assert!((st.zoom - 1.0).abs() < 0.001, "1:1 应复位缩放");
    }

    #[test]
    fn drag_over_7px_pans_and_under_7px_is_click() {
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
        assert!((st.pan[0] - (pan0[0] + 8.0)).abs() < 0.01, "拖动应平移 x");
        assert!((st.pan[1] - (pan0[1] + 2.0)).abs() < 0.01, "拖动应平移 y");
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
    fn four_way_pan_buttons_exist_compact_and_never_cover_nodes() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        for big in [false, true] {
            st.select_chapter(&cat, big, 0);
            let l0 = st.layout(&cat, big);
            // 四个方向按钮 + ◎ 都在主区内
            for (name, r) in [
                ("↑", l0.pan_up),
                ("↓", l0.pan_down),
                ("←", l0.pan_left),
                ("→", l0.pan_right),
                ("◎", l0.pan_center),
            ] {
                assert!(in_rect(l0.main, center(r)), "{name} 按钮应在主区内");
                assert!(r[2] > 8.0 && r[3] > 8.0, "{name} 按钮要有可点击面积");
            }
            // 十字排布：↑ 在 ◎ 正上方，↓ 在正下方，← 在左，→ 在右，两两不重叠
            let c = center(l0.pan_center);
            assert!(center(l0.pan_up)[1] < c[1] && (center(l0.pan_up)[0] - c[0]).abs() < 1.0, "↑ 应在 ◎ 上方");
            assert!(center(l0.pan_down)[1] > c[1] && (center(l0.pan_down)[0] - c[0]).abs() < 1.0, "↓ 应在 ◎ 下方");
            assert!(center(l0.pan_left)[0] < c[0] && (center(l0.pan_left)[1] - c[1]).abs() < 1.0, "← 应在 ◎ 左方");
            assert!(center(l0.pan_right)[0] > c[0] && (center(l0.pan_right)[1] - c[1]).abs() < 1.0, "→ 应在 ◎ 右方");
            let all = [l0.pan_up, l0.pan_down, l0.pan_left, l0.pan_right, l0.pan_center];
            for i in 0..all.len() {
                for j in i + 1..all.len() {
                    assert!(!rects_intersect(all[i], all[j]), "平移按钮不得互相重叠");
                }
            }
            // 紧凑：整个十字占用的包围盒不超过 70x70
            let bx0 = all.iter().map(|r| r[0]).fold(f32::MAX, f32::min);
            let bx1 = all.iter().map(|r| r[0] + r[2]).fold(f32::MIN, f32::max);
            let by0 = all.iter().map(|r| r[1]).fold(f32::MAX, f32::min);
            let by1 = all.iter().map(|r| r[1] + r[3]).fold(f32::MIN, f32::max);
            assert!(bx1 - bx0 <= 70.0 * l0.ts && by1 - by0 <= 70.0 * l0.ts, "十字按钮应紧凑");
            // 不得覆盖任何章节的任何节点
            for ci in 0..cat.chapters.len() {
                st.select_chapter(&cat, big, ci);
                let l = st.layout(&cat, big);
                for n in &l.nodes {
                    for (name, r) in [
                        ("↑", l.pan_up),
                        ("↓", l.pan_down),
                        ("←", l.pan_left),
                        ("→", l.pan_right),
                        ("◎", l.pan_center),
                    ] {
                        assert!(!rects_intersect(n.cell, r), "{name} 按钮不得覆盖节点（章节 {ci}）");
                    }
                }
            }
        }
    }

    #[test]
    fn pan_buttons_shift_pan_by_fixed_step_and_never_open_popup() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let l0 = st.layout(&cat, false);
        let step = PAN_BTN_STEP;
        // ↑：向上看 -> 内容下移 -> pan.y 增大
        let up = center(l0.pan_up);
        st.pan = [0.0, 0.0];
        st.on_press(&cat, false, up);
        let (_c, eff) = st.on_release(&cat, false, up, 100);
        assert!(eff.is_none());
        assert!((st.pan[1] - step).abs() < 0.01, "↑ 应上移 pan.y，实际 {:?}", st.pan);
        assert!((st.pan[0]).abs() < 0.01);
        assert!(st.popup_qi.is_none(), "↑ 不得打开弹窗");
        // ↓：向下看 -> 内容上移
        let down = center(st.layout(&cat, false).pan_down);
        st.on_press(&cat, false, down);
        st.on_release(&cat, false, down, 110);
        assert!(st.pan[1].abs() < 0.01, "↓ 应抵消 ↑，实际 {:?}", st.pan);
        // ←：向左看 -> 内容右移 -> pan.x 增大
        let left = center(st.layout(&cat, false).pan_left);
        st.on_press(&cat, false, left);
        st.on_release(&cat, false, left, 120);
        assert!((st.pan[0] - step).abs() < 0.01, "← 应平移 pan.x，实际 {:?}", st.pan);
        // →：向右看 -> 内容左移
        let right = center(st.layout(&cat, false).pan_right);
        st.on_press(&cat, false, right);
        st.on_release(&cat, false, right, 130);
        assert!(st.pan[0].abs() < 0.01, "→ 应抵消 ←，实际 {:?}", st.pan);
        // 灵敏度：乘 scroll_sensitivity（on_scroll 记录后生效）
        let main_pt = [l0.main[0] + l0.main[2] * 0.5, l0.main[1] + l0.main[3] * 0.5];
        st.on_scroll(&cat, false, main_pt, [0.0, 0.0], 2.0);
        st.pan = [0.0, 0.0];
        let up2 = center(st.layout(&cat, false).pan_up);
        st.on_press(&cat, false, up2);
        st.on_release(&cat, false, up2, 140);
        assert!((st.pan[1] - step * 2.0).abs() < 0.01, "按钮步长应乘 scroll_sensitivity：{:?}", st.pan);
        // 按钮上拖动（>7px）不触发平移、不弹窗
        st.pan = [0.0, 0.0];
        let up3 = center(st.layout(&cat, false).pan_up);
        st.on_press(&cat, false, up3);
        st.on_drag(&cat, false, [up3[0] + 12.0, up3[1]], [12.0, 0.0], 1.0);
        st.on_release(&cat, false, [up3[0] + 12.0, up3[1]], 150);
        assert_eq!(st.pan, [0.0, 0.0], "按钮上拖动不得平移也不得误触");
        assert!(st.popup_qi.is_none());
        // 拖动兜底（down=None）落在按钮上也不平移
        st.on_drag(&cat, false, up3, [15.0, 0.0], 1.0);
        assert_eq!(st.pan, [0.0, 0.0], "兜底拖动落在按钮上不得平移");
    }

    #[test]
    fn center_button_resets_pan_to_auto_centered() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        // 非零偏移 -> 点 ◎ 归零
        st.pan = [37.0, -21.0];
        let pc = center(st.layout(&cat, false).pan_center);
        st.on_press(&cat, false, pc);
        let (_c, eff) = st.on_release(&cat, false, pc, 440);
        assert!(eff.is_none());
        assert_eq!(st.pan, [0.0, 0.0], "◎ 应把画布重置为自动居中");
        assert!(st.popup_qi.is_none(), "◎ 不得打开弹窗");
        // 节点在画布居中位置（pan 归零后节点包围盒中心 ≈ 主区中心）
        let l1 = st.layout(&cat, false);
        let mut min_x = f32::MAX;
        let mut max_x = f32::MIN;
        for n in &l1.nodes {
            min_x = min_x.min(n.cell[0]);
            max_x = max_x.max(n.cell[0] + n.cell[2]);
        }
        let cx = (min_x + max_x) * 0.5;
        assert!((cx - (l1.main[0] + l1.main[2] * 0.5)).abs() <= 2.0, "◎ 后画布应水平居中");
    }

    #[test]
    fn scroll_drives_pan_not_zoom_and_never_opens_popup() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let l = st.layout(&cat, false);
        let main_pt = [l.main[0] + l.main[2] * 0.5, l.main[1] + l.main[3] * 0.5];
        let z0 = st.zoom;
        let pan0 = st.pan;
        // 主区滑动：平移画布，缩放不变
        st.on_scroll(&cat, false, main_pt, [0.0, 2.0], 1.0);
        assert!((st.zoom - z0).abs() < 1e-6, "滚动不得再触发缩放，zoom 仍为 {}", st.zoom);
        assert!(st.pan[1] > pan0[1], "向上滑动应让内容下移（pan.y 增大）");
        let after_up = st.pan;
        st.on_scroll(&cat, false, main_pt, [0.0, -2.0], 1.0);
        assert!((st.pan[1] - pan0[1]).abs() < 1e-3, "反向滑动应抵消");
        assert!((st.zoom - z0).abs() < 1e-6);
        // 横向滑动
        st.on_scroll(&cat, false, main_pt, [3.0, 0.0], 1.0);
        assert!(st.pan[0] > after_up[0] || st.pan[0] > pan0[0], "横向滑动应平移 x");
        assert!((st.zoom - z0).abs() < 1e-6);
        // 灵敏度：更大 sens 平移更多
        st.pan = [0.0, 0.0];
        st.on_scroll(&cat, false, main_pt, [0.0, 1.0], 1.0);
        let d1 = st.pan[1];
        st.pan = [0.0, 0.0];
        st.on_scroll(&cat, false, main_pt, [0.0, 1.0], 2.0);
        let d2 = st.pan[1];
        assert!(d2 > d1, "scroll_sensitivity 应放大平移量：{d2} vs {d1}");
        // 侧栏滚动仍然滚动列表，不动 pan / zoom
        st.pan = [5.0, 5.0];
        let side_pt = [l.side_inner[0] + l.side_inner[2] * 0.5, l.side_inner[1] + 10.0];
        st.on_scroll(&cat, false, side_pt, [0.0, -3.0], 1.0);
        assert_eq!(st.pan, [5.0, 5.0], "侧栏滚动不得平移画布");
        assert!((st.zoom - z0).abs() < 1e-6);
        // 滑动时按下的候选点被取消：松手不弹详情
        st.pan = [0.0, 0.0];
        let n0 = st.layout(&cat, false).nodes[0].clone();
        st.on_press(&cat, false, n0.center);
        st.on_scroll(&cat, false, main_pt, [0.0, 1.5], 1.0);
        let (_c, eff) = st.on_release(&cat, false, n0.center, 600);
        assert!(eff.is_none());
        assert!(st.popup_qi.is_none(), "滑动后松手不得打开详情弹窗");
        // 滑动后同一次按下里的拖动：按轴去重——竖向滑动只占用 y 轴，x 轴拖动仍可平移
        st.pan = [0.0, 0.0];
        let n1 = st.layout(&cat, false).nodes[0].clone();
        st.on_press(&cat, false, n1.center);
        st.on_scroll(&cat, false, main_pt, [0.0, 1.5], 1.0);
        let pan_after_scroll = st.pan;
        st.on_drag(&cat, false, [n1.center[0] + 10.0, n1.center[1]], [10.0, 0.0], 1.0);
        let (_c2, eff2) = st.on_release(&cat, false, [n1.center[0] + 10.0, n1.center[1]], 610);
        assert!(eff2.is_none());
        assert!(st.popup_qi.is_none(), "滑动+拖动后松手不得打开弹窗");
        assert!(
            (st.pan[1] - pan_after_scroll[1]).abs() < 0.001,
            "y 轴已由滑动平移，拖动不得重复叠加 y：{:?} vs {:?}",
            st.pan,
            pan_after_scroll
        );
        assert!(
            st.pan[0] > pan_after_scroll[0],
            "x 轴未被滑动占用，横向拖动必须能平移 pan.x：{:?} vs {:?}",
            st.pan,
            pan_after_scroll
        );
        // 竖向拖动同理：纯横向滑动只占用 x 轴，y 轴拖动仍可平移
        st.pan = [0.0, 0.0];
        let n2 = st.layout(&cat, false).nodes[0].clone();
        st.on_press(&cat, false, n2.center);
        st.on_scroll(&cat, false, main_pt, [1.5, 0.0], 1.0);
        let pan_after_h = st.pan;
        st.on_drag(&cat, false, [n2.center[0], n2.center[1] + 9.0], [0.0, 9.0], 1.0);
        st.on_release(&cat, false, [n2.center[0], n2.center[1] + 9.0], 611);
        assert!(
            st.pan[1] > pan_after_h[1],
            "y 轴未被横向滑动占用，竖向拖动必须能平移 pan.y"
        );
        assert!((st.pan[0] - pan_after_h[0]).abs() < 0.001, "x 轴不得重复叠加");
        // 缩放只由按钮负责：+ / - / 1:1
        let zin = center(st.layout(&cat, false).zoom_in);
        let zb = st.zoom;
        st.on_press(&cat, false, zin);
        st.on_release(&cat, false, zin, 620);
        assert!(st.zoom > zb, "+ 按钮应放大");
        let zout = center(st.layout(&cat, false).zoom_out);
        let zc = st.zoom;
        st.on_press(&cat, false, zout);
        st.on_release(&cat, false, zout, 630);
        assert!(st.zoom < zc, "- 按钮应缩小");
        st.pan = [9.0, 9.0];
        let zres = center(st.layout(&cat, false).zoom_res);
        st.on_press(&cat, false, zres);
        st.on_release(&cat, false, zres, 640);
        assert!((st.zoom - 1.0).abs() < 0.001, "1:1 应复位缩放");
        assert_eq!(st.pan, [0.0, 0.0], "1:1 应复位平移");
    }

    #[test]
    fn locked_node_keeps_item_icon_and_only_adds_small_lock_badge() {
        // 未解锁：仍然画物品图标（不替换成大锁），徽章为小锁
        let (show, badge) = node_icon_plan(QuestStatus::Locked);
        assert!(show, "未解锁节点必须保留物品图标");
        assert_eq!(badge, BadgeKind::Lock, "未解锁节点右下角应叠小锁徽章");
        // 已完成：图标 + 勾徽章
        let (show_done, badge_done) = node_icon_plan(QuestStatus::Completed);
        assert!(show_done);
        assert_eq!(badge_done, BadgeKind::Check);
        // 进行中 / 可领取：图标 + 无徽章
        assert_eq!(node_icon_plan(QuestStatus::InProgress), (true, BadgeKind::None));
        assert_eq!(node_icon_plan(QuestStatus::ReadyToClaim), (true, BadgeKind::None));
        // 小锁徽章本身用 fill/quad 画（不靠字形），且比节点半径小得多
        let mut d = CountingDraw::default();
        draw_node_badge(&mut d, [100.0, 100.0], 8.0, BadgeKind::Lock, 1.0);
        assert!(d.fills > 4, "小锁徽章应由 fill 组成");
        assert_eq!(d.texts, 0, "徽章不得依赖文字字形");
        let mut d2 = CountingDraw::default();
        draw_node_badge(&mut d2, [100.0, 100.0], 8.0, BadgeKind::Check, 1.0);
        assert!(d2.quads >= 2, "勾徽章应由 quad 线段组成");
    }

    #[test]
    fn belt_edges_use_done_green_tracked_gold_pending_gray_and_draw_stripes() {
        // 配色：完成绿、追踪金、未完成灰（看亮色人字箭头/末端箭头）
        let rgb = |c: u32| (((c >> 16) & 0xFF) as i32, ((c >> 8) & 0xFF) as i32, (c & 0xFF) as i32);
        let (_, stripe_done, _) = edge_colors(EdgeKind::Done);
        let (dr, dg, db) = rgb(stripe_done);
        assert!(dg > dr && dg > db, "完成线应偏绿：{dr}/{dg}/{db}");
        let (_, stripe_track, _) = edge_colors(EdgeKind::Tracked);
        let (tr, tg, tb) = rgb(stripe_track);
        assert!(tr > tb && tg > tb, "追踪线应偏金（红绿高于蓝）：{tr}/{tg}/{tb}");
        let (_, stripe_pend, _) = edge_colors(EdgeKind::Pending);
        let (pr, pg, pb) = rgb(stripe_pend);
        assert!(
            (pr - pg).abs() < 40 && (pg - pb).abs() < 70,
            "未完成线应偏灰：{pr}/{pg}/{pb}"
        );
        // 三种配色互不相同
        assert_ne!(edge_colors(EdgeKind::Done), edge_colors(EdgeKind::Tracked));
        assert_ne!(edge_colors(EdgeKind::Done), edge_colors(EdgeKind::Pending));
        assert_ne!(edge_colors(EdgeKind::Tracked), edge_colors(EdgeKind::Pending));
        // kind 选择：追踪 > 完成 > 未完成
        assert_eq!(edge_kind(true, true), EdgeKind::Tracked);
        assert_eq!(edge_kind(true, false), EdgeKind::Done);
        assert_eq!(edge_kind(false, false), EdgeKind::Pending);
        assert_eq!(edge_kind(false, true), EdgeKind::Tracked);
        // 运输带真的画出底带 + 人字箭头 + 末端箭头（大量 quad，不是单线）
        let mut d = CountingDraw::default();
        let stripes = draw_belt_edge(&mut d, [0.0, 0.0], [120.0, 0.0], 8.0, 7.0, BELT_PENDING);
        assert!(stripes >= 4, "运输带应有多枚人字箭头，实际 {stripes}");
        assert!(d.quads > stripes + 3, "运输带应含带体/挡边/箭头 quad，实际 {}", d.quads);
        // 直连路径：无论同高还是跨行斜连，永远单段两点直连（不凑直角）
        let one = belt_route([0.0, 0.0], [100.0, 0.0], 7.0);
        assert_eq!(one.len(), 1);
        let diag = belt_route([0.0, 0.0], [100.0, 60.0], 7.0);
        assert_eq!(diag.len(), 1, "跨行必须直连单段，不得拆成横->竖->横");
        let (ds, de) = diag[0];
        assert!((ds[0]).abs() < 0.01 && (ds[1]).abs() < 0.01, "起点就是源端口");
        // 末端在目标端口前留箭头位：距目标端口 <= arrow
        let gap = (100.0 - de[0]).hypot(60.0 - de[1]);
        assert!(gap <= 7.0 + 0.01 && gap >= 6.0, "末端应停在目标端口前一个箭头距离，实际 {gap}");
        // 直连只产生单段（无内部顶点可当转角，因此不会有转角块）
        assert_eq!(diag.len(), 1, "直连不得拆段");
    }

    #[test]
    fn direct_ports_sit_on_circle_edge_and_edges_are_single_straight_segments() {
        // 1) 直连端口按连线方向落在两圆周边缘，不穿进节点
        let ca = [100.0, 50.0];
        let cb = [180.0, 120.0];
        let ra = 23.0;
        let rb = 23.0;
        let (pa, pb) = direct_ports(ca, cb, ra, rb);
        let da = (pa[0] - ca[0]).hypot(pa[1] - ca[1]);
        let db = (pb[0] - cb[0]).hypot(pb[1] - cb[1]);
        assert!((da - ra).abs() < 0.01, "源端口应在源节点圆周上，实际距圆心 {da}");
        assert!((db - rb).abs() < 0.01, "目标端口应在目标节点圆周上，实际距圆心 {db}");
        // 端口必须在两圆心连线上（方向一致）
        let ux = (cb[0] - ca[0]) / (cb[0] - ca[0]).hypot(cb[1] - ca[1]);
        let uy = (cb[1] - ca[1]) / (cb[0] - ca[0]).hypot(cb[1] - ca[1]);
        assert!((pa[0] - (ca[0] + ux * ra)).abs() < 0.01 && (pa[1] - (ca[1] + uy * ra)).abs() < 0.01);
        // 水平同层：退化为正左右端口
        let (hl, hr) = direct_ports([0.0, 0.0], [100.0, 0.0], 23.0, 23.0);
        assert!((hl[0] - 23.0).abs() < 0.01 && hl[1].abs() < 0.01);
        assert!((hr[0] - 77.0).abs() < 0.01 && hr[1].abs() < 0.01);

        // 2) 直连永远单段、无内部转角顶点
        let segs = belt_route([10.0, 20.0], [180.0, 120.0], 7.0);
        assert_eq!(segs.len(), 1, "直连应单段");
        assert_eq!(segs.len(), 1, "直连单段无转角");

        // 3) 无圆形接头块：整条直连只由带体/挡边/箭头组成
        //    （每枚人字箭头 2 quad + 带体 1 + 两侧挡边 2 + 末端箭头 1）
        let mut d = CountingDraw::default();
        let n = draw_belt_edge(&mut d, [10.0, 20.0], [180.0, 120.0], 8.0, 7.0, BELT_PENDING);
        assert!(n > 0, "斜向直连也要有人字箭头");
        assert_eq!(d.quads, n * 2 + 4, "直连不得多画转角块/接头块：quads={} 箭头={}", d.quads, n);
        assert_eq!(d.fills, 0, "直连不再画任何 fill 圆块（无圆形 O 接头）");

        // 4) 水平单段与斜向单段结构一致（都不靠额外块撑数量）
        let mut d1 = CountingDraw::default();
        let s1 = draw_belt_edge(&mut d1, [10.0, 20.0], [180.0, 20.0], 8.0, 7.0, BELT_PENDING);
        assert!(s1 > 0);
        assert_eq!(d1.fills, 0, "水平直连同样无圆块");
        assert_eq!(d1.quads, s1 * 2 + 4);

        // 5) 分叉共用同一端口：同一对圆心半径算出的端口一致
        let a_center = [0.0, 0.0];
        let b_center = [100.0, 0.0];
        let p1 = direct_ports(a_center, b_center, 23.0, 23.0).0;
        let p2 = direct_ports(a_center, b_center, 23.0, 23.0).0;
        assert_eq!(p1, p2, "同一端口分出的两条带子起点必须一致");

        // 6) 箭头不压节点：尖端落在目标端口之前（<= 端口）
        let end_port = [200.0, 0.0];
        let segs2 = belt_route([0.0, 0.0], end_port, 7.0);
        let last = segs2[segs2.len() - 1];
        assert!(last.1[0] <= end_port[0] + 0.01, "箭头尾部不得越过目标端口");
        assert!(last.1[0] >= end_port[0] - 7.01, "箭头应紧贴目标端口前");
    }

    #[test]
    fn belt_chevrons_follow_segment_direction_and_skip_port_margins() {
        // 人字形箭头：每枚箭头由两条 quad 组成，沿段方向连续排列（横段朝右、竖段朝下）。
        let mut d = CountingDraw::default();
        let n = belt_segment(
            &mut d,
            [0.0, 0.0],
            [100.0, 0.0],
            8.0,
            BELT_PENDING,
            [0.0, 0.0],
            [false, false],
        );
        assert!(n >= 4, "100px 水平段应有至少 4 枚人字箭头，实际 {n}");
        // 每枚箭头 2 条 quad（两翼），带体 1 + 两侧挡边 2
        assert_eq!(d.quads, n * 2 + 3, "人字箭头应为每翼一个 quad，带体/挡边另计");
        // 竖向段同样画得出来（随段轴向转向，不依赖水平）
        let mut dv = CountingDraw::default();
        let nv = belt_segment(
            &mut dv,
            [0.0, 0.0],
            [0.0, 100.0],
            8.0,
            BELT_PENDING,
            [0.0, 0.0],
            [false, false],
        );
        assert!(nv >= 4, "100px 竖直段应有至少 4 枚人字箭头，实际 {nv}");
        assert_eq!(dv.quads, nv * 2 + 3, "竖向段同样只画带体/挡边/箭头");
        // 端口 margin 内不画箭头：两端 margin 吃满后箭头数量归零
        let mut dm = CountingDraw::default();
        let nm = belt_segment(
            &mut dm,
            [0.0, 0.0],
            [40.0, 0.0],
            8.0,
            BELT_PENDING,
            [20.0, 20.0],
            [false, false],
        );
        assert_eq!(nm, 0, "两端 margin 吃满后不得再画箭头");
        // 斜向段：箭头同样沿斜线方向前进（把段方向反过来，箭头也反向）
        let mut da = CountingDraw::default();
        let na = belt_segment(
            &mut da,
            [0.0, 0.0],
            [100.0, 100.0],
            8.0,
            BELT_PENDING,
            [0.0, 0.0],
            [false, false],
        );
        let mut db = CountingDraw::default();
        let nb = belt_segment(
            &mut db,
            [100.0, 100.0],
            [0.0, 0.0],
            8.0,
            BELT_PENDING,
            [0.0, 0.0],
            [false, false],
        );
        assert!(na >= 2 && nb >= 2, "斜向直连带子也要有箭头，实际 {na}/{nb}");
        assert_eq!(na, nb, "反向后箭头数量不变（只是方向相反）");
    }

    #[test]
    fn direct_edges_clear_other_nodes_and_labels() {
        // 用真实 23 个任务数据逐章校验直连走线：
        // 直连线不得穿过其它节点圆，也不得压住其它节点下方标签（标题 + 进度）。
        let cat = catalog();
        let mut total_edges = 0usize;
        for ci in 0..cat.chapters.len() {
            let (world, edges) = chapter_world_layout(&cat, ci);
            assert!(!edges.is_empty(), "章节 {ci} 应有依赖边");
            let cen = |qi: usize| -> [f32; 2] {
                let w = world
                    .iter()
                    .find(|w| w.qi == qi)
                    .expect("节点应在世界布局里");
                [w.wx + CELL_W * 0.5, w.wy + NODE_R + 1.0]
            };
            for (a, b) in &edges {
                total_edges += 1;
                let (pa, pb) = direct_ports(cen(*a), cen(*b), NODE_R + 1.0, NODE_R + 1.0);
                // 端口在各自圆周上
                let da = (pa[0] - cen(*a)[0]).hypot(pa[1] - cen(*a)[1]);
                let db = (pb[0] - cen(*b)[0]).hypot(pb[1] - cen(*b)[1]);
                assert!((da - (NODE_R + 1.0)).abs() < 0.01, "章节 {ci} 端口不在源圆周上");
                assert!((db - (NODE_R + 1.0)).abs() < 0.01, "章节 {ci} 端口不在目标圆周上");
                let segs = belt_route(pa, pb, 6.5);
                assert_eq!(segs.len(), 1, "章节 {ci} 连线 {a}->{b} 必须直连单段");
                let (p0, p1) = segs[0];
                let dx = p1[0] - p0[0];
                let dy = p1[1] - p0[1];
                let l2 = dx * dx + dy * dy;
                for w in &world {
                    if w.qi == *a || w.qi == *b {
                        continue;
                    }
                    let c = [w.wx + CELL_W * 0.5, w.wy + NODE_R + 1.0];
                    // 线段到该节点圆心的最近距离
                    let t = if l2 <= 1e-6 {
                        0.0
                    } else {
                        (((c[0] - p0[0]) * dx + (c[1] - p0[1]) * dy) / l2).clamp(0.0, 1.0)
                    };
                    let near = [p0[0] + dx * t, p0[1] + dy * t];
                    let dist = (c[0] - near[0]).hypot(c[1] - near[1]);
                    if t > 0.02 && t < 0.98 {
                        assert!(
                            dist >= NODE_R + 1.0,
                            "章节 {ci} 直连线 {a}->{b} 穿过节点 {}：dist={dist}",
                            w.qi
                        );
                    }
                    // 节点正下方标签矩形（宽 NODE_LABEL_W、高 20）不得被连线压住
                    let lab = [
                        c[0] - NODE_LABEL_W * 0.5,
                        c[1] + NODE_R + 1.0,
                        NODE_LABEL_W,
                        20.0,
                    ];
                    let mut k = 0;
                    while k <= 120 {
                        let u = k as f32 / 120.0;
                        let x = p0[0] + dx * u;
                        let y = p0[1] + dy * u;
                        assert!(
                            !(x >= lab[0]
                                && x <= lab[0] + lab[2]
                                && y >= lab[1]
                                && y <= lab[1] + lab[3]),
                            "章节 {ci} 直连线 {a}->{b} 压住节点 {} 的标签",
                            w.qi
                        );
                        k += 1;
                    }
                }
            }
        }
        assert!(total_edges >= 20, "应覆盖全部 23 任务里的至少 20 条边，实际 {total_edges}");
    }

    #[test]
    fn zoom_buttons_keep_center_fixed_and_reset_pan() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let l = st.layout(&cat, false);
        let mcx = l.main[0] + l.main[2] * 0.5;
        let mcy = l.main[1] + l.main[3] * 0.5;
        // 取画布中心下当前的世界坐标
        let eff0 = [l.base_pan[0] + st.pan[0], l.base_pan[1] + st.pan[1]];
        let scale0 = l.ts * st.zoom;
        let wx = (mcx - l.main[0] - eff0[0]) / scale0;
        let wy = (mcy - l.main[1] - eff0[1]) / scale0;
        // 点 + 放大：中心世界点保持不动
        let z0 = st.zoom;
        let zin = center(st.layout(&cat, false).zoom_in);
        st.on_press(&cat, false, zin);
        st.on_release(&cat, false, zin, 500);
        assert!(st.zoom > z0, "+ 按钮应放大：{} -> {}", z0, st.zoom);
        let l2 = st.layout(&cat, false);
        let eff1 = [l2.base_pan[0] + st.pan[0], l2.base_pan[1] + st.pan[1]];
        let scale1 = l2.ts * st.zoom;
        let sx = l2.main[0] + eff1[0] + wx * scale1;
        let sy = l2.main[1] + eff1[1] + wy * scale1;
        assert!(
            (sx - mcx).abs() <= 1.5 && (sy - mcy).abs() <= 1.5,
            "缩放应以画布中心为不动点：({sx},{sy}) vs ({mcx},{mcy})"
        );
        // 点 - 缩小
        let z1 = st.zoom;
        let zout = center(st.layout(&cat, false).zoom_out);
        st.on_press(&cat, false, zout);
        st.on_release(&cat, false, zout, 510);
        assert!(st.zoom < z1, "- 按钮应缩小");
        // 1:1 复位缩放和平移
        st.pan = [12.0, -8.0];
        let zres = center(st.layout(&cat, false).zoom_res);
        st.on_press(&cat, false, zres);
        st.on_release(&cat, false, zres, 520);
        assert!((st.zoom - 1.0).abs() < 0.001, "1:1 应复位缩放");
        assert_eq!(st.pan, [0.0, 0.0], "1:1 应复位平移");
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
    fn sidebar_collapse_maximizes_canvas() {
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let main_w_before = st.layout(&cat, false).main[2];
        let tog = center(st.layout(&cat, false).side_toggle);
        st.on_press(&cat, false, tog);
        st.on_release(&cat, false, tog, 120);
        assert!(st.side_collapsed);
        let lc = st.layout(&cat, false);
        assert!(lc.main[2] > main_w_before + 60.0, "折叠后主画布最大化");
        assert_eq!(lc.side[2], 0.0);
        assert!(lc.side_rows.is_empty());
    }

    #[test]
    fn banner_kind_classifies_success_and_failure() {
        assert!(banner_success("[任务] 已领取「木工入门」奖励：minecraft:torch x8"));
        assert!(banner_success("[任务] 正在追踪：石器时代"));
        assert!(banner_success("[任务] 已取消追踪"));
        assert!(banner_success("[任务] 已切换到章节：初入荒野"));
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
        let tracked = "questcore:kill_zombie";
        assert!(cat.find(tracked).is_some());
        let chain = tracked_chain(&cat, Some(tracked));
        assert!(chain.contains(&("questcore:mine_stone".to_string(), "questcore:kill_zombie".to_string())));
        assert!(chain.contains(&("questcore:craft_planks".to_string(), "questcore:mine_stone".to_string())));
        assert!(tracked_chain(&cat, None).is_empty());
        for (from, to) in &chain {
            let toq = &cat.quests[cat.find(to).unwrap()];
            assert!(toq.prerequisites.contains(from), "追踪链边必须是真实前置");
        }
    }

    // ====== 验证圆/圆环/线段/运输带确实用 fill/quad 近似（无 circle API） ======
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
        fill_circle(&mut d, 100.0, 100.0, 20.0, 0xFFFFFFFF);
        assert!(d.fills >= 8, "圆应由多条 fill 扫描线近似，实际 {}", d.fills);
        stroke_circle(&mut d, 100.0, 100.0, 20.0, 16.0, 0xFF00FF00, 24);
        assert!(d.quads >= 24, "圆环应由多段 quad 近似，实际 {}", d.quads);
        let q0 = d.quads;
        stroke_line(&mut d, [0.0, 0.0], [40.0, 0.0], 2.0, 0xFFFFFFFF);
        assert!(d.quads > q0, "线段应使用 quad");
        let q1 = d.quads;
        arrow_head(&mut d, [40.0, 0.0], [1.0, 0.0], 6.0, 0xFFFFFFFF);
        assert!(d.quads > q1, "箭头应使用 quad");
        let t0 = d.texts;
        draw_lock_icon(&mut d, [50.0, 50.0], 12.0, 0xFFFFFFFF);
        draw_check_icon(&mut d, [80.0, 50.0], 12.0, 0xFFFFFFFF);
        assert_eq!(d.texts, t0, "图标不得依赖文字字形来伪装");
        assert!(d.quads > q1, "勾图标应使用 quad 线段");
    }

    #[test]
    fn world_layout_per_chapter_matches_hierarchy_and_cache() {
        let cat = catalog();
        for ci in 0..cat.chapters.len() {
            let (world, edges) = chapter_world_layout(&cat, ci);
            let qis = chapter_quest_indices(&cat, ci);
            assert_eq!(world.len(), qis.len());
            for w in &world {
                assert!(qis.contains(&w.qi));
                assert_eq!(&cat.quests[w.qi].chapter, &cat.chapters[ci]);
                assert_eq!(&cat.quests[w.qi].group, &cat.chapter_group[ci]);
            }
            // 每条边都在本章内
            for (a, b) in &edges {
                assert!(qis.contains(a) && qis.contains(b), "跨章边不应出现在画布内");
            }
        }
        let (w1, e1) = chapter_world_layout(&cat, 0);
        let (w2, e2) = chapter_world_layout(&cat, 0);
        assert_eq!(w1.len(), w2.len());
        assert_eq!(e1.len(), e2.len());
        // 分组章节索引与章节组映射一致
        for gi in 0..cat.groups.len() {
            for ci in &cat.group_chapters[gi] {
                assert_eq!(&cat.chapter_group[*ci], &cat.groups[gi]);
            }
        }
    }

    #[test]
    fn popup_reward_flag_never_overlaps_item_icon() {
        // 奖励区：图标在左上，文字列从图标右侧起；「（已领取）」与池子说明都从文字列 x 起，绝不压图标。
        let ts = 1.0_f32;
        let rew_box = [200.0, 100.0, 140.0, 58.0 * ts];
        let icon = popup_reward_icon_rect(rew_box, ts);
        let tx = popup_reward_text_x(rew_box, ts);
        assert!(tx >= icon[0] + icon[2], "文字列 x 必须在图标右侧");
        let oy = rew_box[1] + 17.0 * ts;
        for rw in [
            Reward::Item { item: "minecraft:apple".into(), count: 4 },
            Reward::Xp { count: 30 },
            Reward::Random {
                rolls: 1,
                pool: vec![
                    crate::quest_def::PoolEntry { item: "minecraft:apple".into(), count: 4, weight: 3 },
                    crate::quest_def::PoolEntry { item: "minecraft:bread".into(), count: 2, weight: 1 },
                ],
            },
        ] {
            let lines = popup_reward_lines(&rw, true);
            assert!(lines.len() <= 3, "奖励区最多 3 行，实际 {lines:?}");
            assert!(lines.last().unwrap().contains("已领取"), "已领取行应在最后");
            // 逐行验证：文字左缘在文字列 x（不进入图标矩形）
            let mut y = oy;
            for line in &lines {
                let lrect = [tx, y, 10.0 * line.chars().count() as f32, 11.0 * ts];
                assert!(
                    !rects_intersect(lrect, icon),
                    "行「{line}」不得压住奖励图标：line={lrect:?} icon={icon:?}"
                );
                y += 11.0 * ts;
            }
            // 全部行都在奖励框内
            assert!(y <= rew_box[1] + rew_box[3] + 0.001, "奖励文字不得溢出奖励框：{y} > {}", rew_box[1] + rew_box[3]);
        }
        // 经验奖励无图标时文字从框内左缘开始
        let lines = popup_reward_lines(&Reward::Xp { count: 30 }, false);
        assert_eq!(lines, vec!["经验值 +30".to_string()]);
    }

    #[test]
    fn reward_texts_never_leak_raw_minecraft_ids() {
        // 所有奖励摘要 / 弹窗行 / 横幅回执都不得出现 minecraft: 原始 id
        for q in &catalog().quests {
            let sum = q.reward.summary();
            assert!(!sum.contains("minecraft:"), "任务 {} 奖励摘要泄漏原始 id: {sum}", q.id);
            for line in popup_reward_lines(&q.reward, true) {
                assert!(!line.contains("minecraft:"), "任务 {} 弹窗行泄漏原始 id: {line}", q.id);
            }
        }
        // 内置任务里确实有 random 与 submit_item
        let has_random = catalog().quests.iter().any(|q| matches!(q.reward, Reward::Random { .. }));
        let has_submit = catalog().quests.iter().any(|q| q.objective.kind == ObjType::SubmitItem);
        assert!(has_random, "内置任务应含随机奖励示例");
        assert!(has_submit, "内置任务应含提交物品示例");
        // 横幅成功判定仍能识别中文回执
        assert!(banner_success("[任务] 已领取「木工入门」奖励：火把 x8"));
        assert!(banner_success("[任务] 已领取「上缴木料」随机奖励：苹果 x4"));
        assert!(banner_success("[任务] 已提交物品：原木 x8"));
    }

    #[test]
    fn drag_without_press_fallback_pans_and_ignores_buttons() {
        // down=None（触摸拖动前未收到 press）时：主区内直接按 delta 平移，不弹详情
        let cat = catalog();
        let mut st = fresh_state(&cat);
        let l = st.layout(&cat, false);
        let mid = [l.main[0] + l.main[2] * 0.5, l.main[1] + l.main[3] * 0.5];
        assert!(st.down.is_none());
        st.on_drag(&cat, false, mid, [12.0, -4.0], 1.0);
        assert!((st.pan[0] - 12.0).abs() < 0.01, "兜底拖动应平移 x");
        assert!((st.pan[1] + 4.0).abs() < 0.01, "兜底拖动应平移 y");
        assert!(st.popup_qi.is_none(), "兜底拖动不得弹详情");
        // 落在缩放/回中按钮上不平移、不误触
        let zin = center(l.zoom_in);
        let pan_before = st.pan;
        st.on_drag(&cat, false, zin, [10.0, 0.0], 1.0);
        assert_eq!(st.pan, pan_before, "按钮上拖动不得平移");
        assert!(st.popup_qi.is_none());
        // 弹窗打开时兜底拖动不平移
        st.popup_qi = Some(0);
        st.on_drag(&cat, false, mid, [10.0, 0.0], 1.0);
        assert_eq!(st.pan, pan_before, "弹窗打开时不得平移画布");
    }

    #[test]
    fn submit_item_popup_shows_submit_button_and_emits_submit_command() {
        let cat = catalog();
        let qi = cat
            .quests
            .iter()
            .position(|q| q.objective.kind == ObjType::SubmitItem)
            .expect("内置任务应含 submit_item");
        let qid = cat.quests[qi].id.clone();
        let short = short_quest_id(&qid).to_string();
        let mut st = fresh_state(&cat);
        // 切到该任务所在章节
        let ci = cat.chapters.iter().position(|c| c == &cat.quests[qi].chapter).unwrap();
        st.select_chapter(&cat, false, ci);
        st.popup_qi = Some(qi);
        st.synced_view.insert(qid.clone(), (1, 0));
        let pop = st.layout(&cat, false).popup.clone().unwrap();
        let claim_c = center(pop.claim);
        st.on_press(&cat, false, claim_c);
        let (_c, eff) = st.on_release(&cat, false, claim_c, 700);
        match eff {
            Some(UiEffect::RawCommand(cmd)) => {
                assert_eq!(cmd, format!("/quest submit {short}"), "提交型任务未完成时应发 /quest submit");
                assert!(!cmd.contains(':'));
            }
            other => panic!("expected submit command, got {other:?}"),
        }
        // 目标达成（状态码 2）后改为领取奖励命令
        st.synced_view.insert(qid.clone(), (2, cat.quests[qi].objective.count));
        st.on_press(&cat, false, claim_c);
        let (_c, eff2) = st.on_release(&cat, false, claim_c, 710);
        match eff2 {
            Some(UiEffect::RawCommand(cmd)) => {
                assert_eq!(cmd, format!("/quest claim {short}"), "提交完成应发领取命令");
            }
            other => panic!("expected claim command, got {other:?}"),
        }
        // 已领取：禁用，不再发命令
        st.synced_view.insert(qid.clone(), (3, cat.quests[qi].objective.count));
        st.on_press(&cat, false, claim_c);
        let (_c, eff3) = st.on_release(&cat, false, claim_c, 720);
        assert!(eff3.is_none(), "已领取不得再发命令");
        // 未解锁：拒绝并红字提示
        st.synced_view.insert(qid.clone(), (0, 0));
        st.on_press(&cat, false, claim_c);
        let (_c, eff4) = st.on_release(&cat, false, claim_c, 730);
        assert!(eff4.is_none());
        assert!(!st.banner.as_ref().unwrap().success);
        // 节点进度文案：未解锁 0/N、已解锁未完成「待提交」、完成 100%
        assert_eq!(progress_label_for(&cat.quests[qi], QuestStatus::Locked, 0), format!("0/{}", cat.quests[qi].objective.count));
        assert_eq!(progress_label_for(&cat.quests[qi], QuestStatus::InProgress, 0), "待提交");
        assert_eq!(progress_label_for(&cat.quests[qi], QuestStatus::ReadyToClaim, 0), "100%");
    }

    #[test]
    fn progress_label_matches_compact_formats() {
        assert_eq!(progress_label(QuestStatus::Completed, 8, 8), "100%");
        assert_eq!(progress_label(QuestStatus::ReadyToClaim, 8, 8), "100%");
        assert_eq!(progress_label(QuestStatus::InProgress, 8, 10), "8/10");
        assert_eq!(progress_label(QuestStatus::Locked, 99, 10), "0/10");
    }
}
