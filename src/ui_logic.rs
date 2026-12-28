//! 纯逻辑 UI 状态与几何（无 Host 依赖，可单测）：
//! - 任务屏布局比例（顶部极简栏 + 可折叠侧边栏 + 大主视图 + 底部工具条）与详情抽屉宽度；
//! - 节点树 `TreeView`：单指拖动只调用 `pan_by`（绝不改 zoom），缩放只由 +/- 按钮 / 百分比重置改变；
//! - 滚轮事件分流：拖拽期间一律忽略，节点树里滚轮只平移绝不缩放（触屏手势在部分路径会被合成为滚轮事件）；
//! - HUD 折叠动作解析、持久化值解析与 **GUI 像素**（与 `DrawContext::size()` / `host.cursor()` 同一坐标系）矩形。

pub const TOPBAR_H: f32 = 24.0;
pub const BOTTOMBAR_H: f32 = 20.0;
pub const SIDEBAR_W: f32 = 96.0;
pub const SIDEBAR_COLLAPSED_W: f32 = 30.0;
pub const PANEL_MARGIN: f32 = 2.0;
pub const DRAG_THRESHOLD: f32 = 7.0;

pub const DEFAULT_ZOOM: f32 = 0.85;
pub const MIN_ZOOM: f32 = 0.45;
pub const MAX_ZOOM: f32 = 1.8;

/// 旧接口 `pan_by` 使用的默认内容世界尺寸（列步长 220 * 5, 行步长 108 * 8）。
pub const DEFAULT_CONTENT: [f32; 2] = [220.0 * 5.0, 108.0 * 8.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    List,
    Tree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelAction {
    None,
    ScrollList,
    /// 节点树里滚轮只做平移，**绝不改 zoom**
    PanTree,
    ScrollSidebar,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeView {
    pub pan: (f32, f32),
    pub zoom: f32,
}

impl Default for TreeView {
    fn default() -> Self {
        Self { pan: (0.0, 0.0), zoom: DEFAULT_ZOOM }
    }
}

impl TreeView {
    /// 平移：**只改 pan，不碰 zoom**。canvas 为当前画布逻辑矩形，content 为内容世界包围盒 `[w, h]`。
    /// 等价于 `apply_pan`。
    #[cfg(test)]
    pub fn pan_by(&mut self, dx: f32, dy: f32, canvas: [f32; 4]) {
        self.apply_pan(dx, dy, canvas, DEFAULT_CONTENT);
    }

    /// 带内容尺寸的平移（纯函数）：dx/dy 同时加到 pan.x / pan.y，再按内容边界 clamp。
    pub fn apply_pan(&mut self, dx: f32, dy: f32, canvas: [f32; 4], content: [f32; 2]) {
        self.pan.0 += dx;
        self.pan.1 += dy;
        self.clamp_pan_with(canvas, content);
    }

    /// 边界：允许把内容的一端拖到画布任意位置，但不能完全拖丢：
    /// 水平/垂直分别以“内容实际像素尺寸 * zoom + 画布尺寸”为限，最小 300。
    /// 内容宽高来自布局包围盒（不再硬编码列数），换布局/换分类也不会把某一轴锁死。
    pub fn clamp_pan_with(&mut self, canvas: [f32; 4], content: [f32; 2]) {
        let cw = canvas[2].max(1.0);
        let ch = canvas[3].max(1.0);
        let lim_x = (content[0] * self.zoom + cw).max(300.0);
        let lim_y = (content[1] * self.zoom + ch).max(300.0);
        self.pan.0 = self.pan.0.clamp(-lim_x, lim_x);
        self.pan.1 = self.pan.1.clamp(-lim_y, lim_y);
    }

    /// 平移按钮步长：画布宽/高的 1/4（至少 48）。
    pub fn pan_step(canvas: [f32; 4]) -> [f32; 2] {
        [(canvas[2] * 0.25).max(48.0), (canvas[3] * 0.25).max(48.0)]
    }

    /// 缩放按钮 `+`：只由显式按钮触发。
    pub fn zoom_in(&mut self) {
        self.set_zoom(self.zoom * 1.18);
    }

    /// 缩放按钮 `-`：只由显式按钮触发。
    pub fn zoom_out(&mut self) {
        self.set_zoom(self.zoom / 1.18);
    }

    /// 点击百分比按钮：重置缩放回默认值（不改 pan）。
    pub fn reset_zoom(&mut self) {
        self.set_zoom(DEFAULT_ZOOM);
    }

    pub fn set_zoom(&mut self, z: f32) {
        self.zoom = z.clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// 重置视图：pan 归零 + zoom 回默认。
    pub fn reset(&mut self) {
        self.pan = (0.0, 0.0);
        self.zoom = DEFAULT_ZOOM;
    }

    pub fn zoom_percent(&self) -> i32 {
        (self.zoom * 100.0).round() as i32
    }
}

/// 滚轮事件分流（纯逻辑）。
/// - 正在拖拽（`dragging == true`）时任何滚轮都忽略：防止触屏拖动手势被合成为滚轮引发误缩放；
/// - 节点树里滚轮只做平移（`PanTree`），**缩放永远不会由滚轮触发**；
/// - 列表 / 侧边栏滚轮只做滚动。
pub fn wheel_action(
    mode: ViewMode,
    dragging: bool,
    in_list: bool,
    in_canvas: bool,
    in_sidebar: bool,
) -> WheelAction {
    if dragging {
        return WheelAction::None;
    }
    match mode {
        ViewMode::List => {
            if in_list {
                WheelAction::ScrollList
            } else if in_sidebar {
                WheelAction::ScrollSidebar
            } else {
                WheelAction::None
            }
        }
        ViewMode::Tree => {
            if in_canvas {
                WheelAction::PanTree
            } else if in_sidebar {
                WheelAction::ScrollSidebar
            } else {
                WheelAction::None
            }
        }
    }
}

// ============================================================================
// HUD 折叠动作 / 持久化
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudAction {
    Collapse,
    Expand,
    Toggle,
}

pub fn parse_hud_action(s: &str) -> Option<HudAction> {
    match s.trim().to_ascii_lowercase().as_str() {
        "collapse" | "fold" | "1" => Some(HudAction::Collapse),
        "expand" | "open" | "unfold" | "0" => Some(HudAction::Expand),
        "toggle" | "" => Some(HudAction::Toggle),
        _ => None,
    }
}

pub fn next_hud_collapsed(cur: bool, act: HudAction) -> bool {
    match act {
        HudAction::Collapse => true,
        HudAction::Expand => false,
        HudAction::Toggle => !cur,
    }
}

/// 设置持久化值与客户端缓存的合并：设置读取成功时以设置（落盘值）为准，读取失败才回落缓存。
/// 这保证「折叠状态重启后保持」：重启后缓存默认 false，但设置里存着 true → 结果 true。
pub fn resolve_hud_collapsed(setting: Option<bool>, cache: bool) -> bool {
    setting.unwrap_or(cache)
}

// ============================================================================
// HUD 几何（全部为 GUI 像素：与 `DrawContext::size()` 和 `host.cursor()` 一致）
// ============================================================================

/// HUD 距屏幕右边缘的固定留白（GUI 像素）。
pub const HUD_MARGIN_RIGHT: f32 = 4.0;

pub fn hud_x(sw: f32, pw: f32) -> f32 {
    (sw - pw - HUD_MARGIN_RIGHT).max(2.0)
}

pub fn hud_y(sh: f32, ph: f32, y_offset: f32) -> f32 {
    y_offset.clamp(0.0, (sh - ph - 1.0).max(0.0))
}

/// 折叠态胶囊矩形（GUI 像素）。`text_w`/`btn_w` 为缩放前逻辑宽度，内部只乘一次 `s`。
pub fn collapsed_hud_rect(sw: f32, sh: f32, s: f32, text_w: f32, btn_w: f32, y_offset: f32) -> [f32; 4] {
    let pw_l = (text_w.min(150.0) + btn_w + 9.0).clamp(70.0, 230.0);
    let pw = pw_l * s;
    let ph = 18.0 * s;
    [hud_x(sw, pw), hud_y(sh, ph, y_offset), pw, ph]
}

/// 展开态面板矩形（GUI 像素）。`content_w_l`/`ph_l` 为逻辑尺寸，内部只乘一次 `s`。
pub fn expanded_hud_rect(sw: f32, sh: f32, s: f32, content_w_l: f32, ph_l: f32, y_offset: f32) -> [f32; 4] {
    let max_w_l = (sw * 0.68 / s.max(0.01)).max(120.0);
    let pw = content_w_l.clamp(120.0, max_w_l) * s;
    let ph = (ph_l * s).min((sh - y_offset - 1.0).max(24.0));
    [hud_x(sw, pw), hud_y(sh, ph, y_offset), pw, ph]
}

pub fn rect_contains(r: [f32; 4], x: f32, y: f32) -> bool {
    r[2] > 0.0 && r[3] > 0.0 && x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3]
}

// ============================================================================
// 任务屏布局（顶部极简栏 + 可折叠侧边栏 + 大主视图 + 底部工具条）
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenMetrics {
    pub panel: [f32; 4],
    pub topbar: [f32; 4],
    pub bottombar: [f32; 4],
    pub sidebar: [f32; 4],
    pub main: [f32; 4],
}

pub fn sidebar_width(collapsed: bool) -> f32 {
    if collapsed { SIDEBAR_COLLAPSED_W } else { SIDEBAR_W }
}

pub fn sidebar_toggle(collapsed: bool) -> bool {
    !collapsed
}

pub fn screen_metrics(sw: f32, sh: f32, sidebar_collapsed: bool) -> ScreenMetrics {
    let px = PANEL_MARGIN;
    let py = PANEL_MARGIN;
    let pw = (sw - PANEL_MARGIN * 2.0).max(120.0);
    let ph = (sh - PANEL_MARGIN * 2.0).max(120.0);
    let topbar = [px, py, pw, TOPBAR_H];
    let bottombar = [px, py + ph - BOTTOMBAR_H, pw, BOTTOMBAR_H];
    let body_y = py + TOPBAR_H;
    let body_h = (ph - TOPBAR_H - BOTTOMBAR_H).max(40.0);
    let sbw = sidebar_width(sidebar_collapsed).min(pw * 0.3);
    let sidebar = [px, body_y, sbw, body_h];
    let main = [px + sbw, body_y, pw - sbw, body_h];
    ScreenMetrics { panel: [px, py, pw, ph], topbar, bottombar, sidebar, main }
}

/// 右侧详情抽屉宽度（v4 加宽）：按画布的 40% 自适应，夹在 176~210 之间，且不超过画布 45%。
/// 手机 555×256（画布约 457）→ 约 183（落在要求的 180~210 区间）；宽屏上限 210；
/// 小屏时最多占画布 45%，主视图始终保留 ≥55% 可见区域。
pub fn detail_width(canvas_w: f32) -> f32 {
    (canvas_w * 0.40).clamp(176.0, 210.0).min(canvas_w * 0.45).max(0.0)
}

/// 节点树 scissor 矩形：在画布基础上向四周外扩 4px，避免贴边节点的边框/选中金边被裁掉。
pub fn tree_clip_rect(canvas: [f32; 4]) -> [f32; 4] {
    [canvas[0] - 4.0, canvas[1] - 4.0, canvas[2] + 8.0, canvas[3] + 8.0]
}

/// 选中金边矩形：节点卡片矩形外扩 1.5px，线宽 ≥2px，四边闭合。
pub fn selected_outline_rect(node: [f32; 4]) -> [f32; 4] {
    [node[0] - 1.5, node[1] - 1.5, node[2] + 3.0, node[3] + 3.0]
}

/// 选中金边线宽（逻辑像素，≥ 2）。
pub const SELECTED_BORDER_W: f32 = 2.5;

/// 触控 HUD 顶栏的 Back / Keys 按钮区（右上角）占宽，顶栏右侧按钮组必须内缩避让。
pub const TOUCH_BACK_INSET: f32 = 56.0;

/// 详情抽屉的竖向堆叠布局（纯函数，供 `draw_detail_drawer` 与单测共用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetailItem {
    pub height: f32,
    pub gap_after: f32,
}

/// 从 `start_y` 起依次堆叠 `items`，顶部超出 `limit_y` 就不放。
/// 返回每项顶部 y（放不下的为 None；之前的项即使放得下也保留）。
pub fn detail_stack(start_y: f32, limit_y: f32, items: &[DetailItem]) -> Vec<Option<f32>> {
    let mut out = Vec::with_capacity(items.len());
    let mut y = start_y;
    let mut stopped = false;
    for it in items {
        if stopped || y + it.height > limit_y + 0.001 {
            out.push(None);
            stopped = true;
            continue;
        }
        out.push(Some(y));
        y += it.height + it.gap_after;
    }
    out
}

// ============================================================================
// 顶栏按钮几何（右侧按钮组内缩 `TOUCH_BACK_INSET` 避开触控 HUD 的 Back 按钮）
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TopbarRects {
    pub list: [f32; 4],
    pub tree: [f32; 4],
    pub close: [f32; 4],
}

/// 顶栏右侧三个按钮（`关闭` / `节点树` / `列表`）的矩形。
/// 关闭按钮右缘内缩 `TOUCH_BACK_INSET`，避免与 Android 触控 HUD 右上角 Back 按钮重叠。
pub fn topbar_rects(topbar: [f32; 4]) -> TopbarRects {
    let close = [
        topbar[0] + topbar[2] - 44.0 - TOUCH_BACK_INSET,
        topbar[1] + 2.0,
        42.0,
        20.0,
    ];
    let tree = [close[0] - 50.0, topbar[1] + 2.0, 46.0, 20.0];
    let list = [tree[0] - 48.0, topbar[1] + 2.0, 44.0, 20.0];
    TopbarRects { list, tree, close }
}

// ============================================================================
// 详情抽屉的完整竖向布局（纯函数）：标题 1~2 行 → 状态/分类/分支 → 优先级星标
// → 描述 → 目标 → 前置列表 → 奖励。严禁重叠，超限则后面的项不画。
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub struct DetailLayoutPos {
    /// 标题行 y（最多 2 行）
    pub title_ys: Vec<f32>,
    /// 状态 · 分类 · 分支 一行
    pub badge_y: Option<f32>,
    /// 优先级星标独立一行（描述之上，不会压到描述）
    pub pri_y: Option<f32>,
    /// 描述换行行 y
    pub desc_ys: Vec<f32>,
    /// 目标进度行 y
    pub obj_ys: Vec<f32>,
    /// “前置（点按跳转）：” 标题 y
    pub req_head_y: Option<f32>,
    /// 每个前置可点行 y
    pub req_ys: Vec<f32>,
    /// 奖励行 y
    pub reward_y: Option<f32>,
}

pub const DETAIL_TITLE_LINE_H: f32 = 12.0;
pub const DETAIL_LINE_H: f32 = 10.4;
pub const DETAIL_REQ_ROW_H: f32 = 14.0;

/// 按顺序推进 y，并保证每一项的底部不超过 `limit_y`。
pub fn detail_layout(
    start_y: f32,
    limit_y: f32,
    title_lines: usize,
    desc_lines: usize,
    obj_count: usize,
    req_count: usize,
    has_pri: bool,
) -> DetailLayoutPos {
    // 把所有项拍平成一个序列，交给 `detail_stack` 顺序堆叠，天然不会重叠。
    // 状态·分类·分支行与 priority 星标共用一行（星标右对齐，符合“独立一行或右对齐”），
    // 以在手机小屏上给目标/前置/奖励留出空间。
    #[derive(Clone, Copy)]
    enum K {
        Title,
        Badge,
        Pri,
        Desc,
        Obj,
        ReqHead,
        Req,
        Reward,
    }
    let mut seq: Vec<(K, DetailItem)> = Vec::new();
    for i in 0..title_lines {
        let gap = if i + 1 == title_lines { 1.0 } else { 0.4 };
        seq.push((K::Title, DetailItem { height: DETAIL_TITLE_LINE_H, gap_after: gap }));
    }
    seq.push((K::Badge, DetailItem { height: 11.0, gap_after: 2.0 }));
    if has_pri {
        // 与 Badge 同一行右对齐（height 0 占位，不推进 y，不会重叠）
        seq.push((K::Pri, DetailItem { height: 0.0, gap_after: 0.0 }));
    }
    for i in 0..desc_lines {
        let gap = if i + 1 == desc_lines { 2.0 } else { 0.2 };
        seq.push((K::Desc, DetailItem { height: DETAIL_LINE_H, gap_after: gap }));
    }
    for _ in 0..obj_count {
        seq.push((K::Obj, DetailItem { height: DETAIL_LINE_H + 0.4, gap_after: 0.4 }));
    }
    if obj_count > 0 {
        if let Some(last) = seq.last_mut() {
            last.1.gap_after = 2.0;
        }
    }
    if req_count > 0 {
        seq.push((K::ReqHead, DetailItem { height: 11.0, gap_after: 0.5 }));
        for i in 0..req_count {
            let gap = if i + 1 == req_count { 2.0 } else { 0.5 };
            seq.push((K::Req, DetailItem { height: DETAIL_REQ_ROW_H, gap_after: gap }));
        }
    }
    seq.push((K::Reward, DetailItem { height: 12.5, gap_after: 0.0 }));

    // 星标与 Badge 同行：把 Pri 插到 Badge 后面但不推进 y。
    // 做法：先把不带 Pri 的项交给 detail_stack，再把 Pri 映射到 Badge 的 y。
    let body: Vec<(K, DetailItem)> = seq.iter().copied().filter(|(k, _)| !matches!(k, K::Pri)).collect();
    let items: Vec<DetailItem> = body.iter().map(|(_, it)| *it).collect();
    let ys = detail_stack(start_y, limit_y, &items);
    let mut out = DetailLayoutPos {
        title_ys: Vec::new(),
        badge_y: None,
        pri_y: None,
        desc_ys: Vec::new(),
        obj_ys: Vec::new(),
        req_head_y: None,
        req_ys: Vec::new(),
        reward_y: None,
    };
    for ((k, _), y) in body.iter().zip(ys.into_iter()) {
        match k {
            K::Title => out.title_ys.extend(y),
            K::Badge => out.badge_y = y,
            K::Pri => {}
            K::Desc => out.desc_ys.extend(y),
            K::Obj => out.obj_ys.extend(y),
            K::ReqHead => out.req_head_y = y,
            K::Req => out.req_ys.extend(y),
            K::Reward => out.reward_y = y,
        }
    }
    if has_pri {
        // 状态行渲染出来才显示星标（同 y 右对齐）
        out.pri_y = out.badge_y;
    }
    out
}

// ============================================================================
// 选中节点可见性：把节点从右侧详情抽屉遮挡区拉回可见画布内
// ============================================================================

/// 计算平移补偿量 `(dx, dy)`，使 `rect`（屏幕坐标）完整落入 `view` 内（四周留 `margin`）。
/// 若节点比视口还大，则优先对齐左/上边。
pub fn ensure_rect_visible(rect: [f32; 4], view: [f32; 4], margin: f32) -> (f32, f32) {
    let left = view[0] + margin;
    let top = view[1] + margin;
    let right = view[0] + view[2] - margin;
    let bottom = view[1] + view[3] - margin;
    let mut dx = 0.0f32;
    let mut dy = 0.0f32;
    if rect[2] <= (right - left) {
        if rect[0] < left {
            dx = left - rect[0];
        } else if rect[0] + rect[2] > right {
            dx = right - (rect[0] + rect[2]);
        }
    } else if rect[0] > left {
        dx = left - rect[0];
    }
    if rect[3] <= (bottom - top) {
        if rect[1] < top {
            dy = top - rect[1];
        } else if rect[1] + rect[3] > bottom {
            dy = bottom - (rect[1] + rect[3]);
        }
    } else if rect[1] > top {
        dy = top - rect[1];
    }
    (dx, dy)
}
